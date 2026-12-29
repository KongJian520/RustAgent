import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Tooltip } from "@base-ui/react/tooltip";
import { Check, FileText, Folder } from "lucide-react";
import type { SessionSummary } from "../../api/types";

interface ChatHeaderProps {
  session: SessionSummary;
}

const ABNORMAL_STATUS_KEY: Partial<
  Record<
    SessionSummary["turn_status"],
    "statusRunning" | "statusCancelled" | "statusFailed"
  >
> = {
  running: "statusRunning",
  cancelled: "statusCancelled",
  failed: "statusFailed",
};

export function ChatHeader({ session }: ChatHeaderProps) {
  const { t } = useTranslation();
  const [copiedPath, setCopiedPath] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const handleCopyWorkspace = () => {
    if (!session.workspace_root || typeof navigator === "undefined") return;
    void navigator.clipboard?.writeText(session.workspace_root).then(() => {
      setCopiedPath(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedPath(false);
      }, 1600);
    });
  };

  const statusKey = ABNORMAL_STATUS_KEY[session.turn_status];
  const isCustomWorkspace =
    Boolean(session.workspace_root) && !session.workspace_managed;

  return (
    <header
      className="flex h-12 shrink-0 items-center justify-between gap-3 border-b px-5"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="truncate text-[13.5px] font-medium text-[var(--text-primary)]">
          {session.title || session.id}
        </span>
        {statusKey && (
          <span
            className="inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10.5px] font-medium"
            style={
              session.turn_status === "failed"
                ? {
                    borderColor: "rgba(220, 38, 38, 0.28)",
                    background: "rgba(220, 38, 38, 0.08)",
                    color: "#dc2626",
                  }
                : session.turn_status === "running"
                  ? {
                      borderColor:
                        "color-mix(in srgb, var(--accent-warm) 35%, transparent)",
                      background:
                        "color-mix(in srgb, var(--accent-warm) 10%, transparent)",
                      color: "var(--accent-warm)",
                    }
                  : {
                      borderColor: "var(--border-hairline)",
                      background: "var(--bg-subtle)",
                      color: "var(--text-muted)",
                    }
            }
          >
            {session.turn_status === "running" && (
              <span className="dot-pulse h-1.5 w-1.5 rounded-full bg-[var(--accent-warm)]" />
            )}
            <span>{t(statusKey)}</span>
          </span>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        {isCustomWorkspace && session.workspace_root && (
          <Tooltip.Root>
            <Tooltip.Trigger
              render={
                <Button
                  type="button"
                  onClick={handleCopyWorkspace}
                  className="hidden min-w-0 max-w-[240px] items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)] sm:inline-flex"
                  style={{ color: "var(--text-muted)" }}
                />
              }
            >
              {copiedPath ? (
                <Check
                  className="h-3 w-3 shrink-0"
                  style={{ color: "var(--status-run)" }}
                />
              ) : (
                <Folder className="h-3 w-3 shrink-0" />
              )}
              <span className="truncate font-mono">
                {session.workspace_root}
              </span>
            </Tooltip.Trigger>
            <Tooltip.Portal>
              <Tooltip.Positioner sideOffset={6} className="z-[80]">
                <Tooltip.Popup className="popover-surface max-w-[360px] break-all rounded-md px-2 py-1 font-mono text-[11px]">
                  {copiedPath
                    ? t("copiedWorkspacePath")
                    : session.workspace_root}
                </Tooltip.Popup>
              </Tooltip.Positioner>
            </Tooltip.Portal>
          </Tooltip.Root>
        )}
        {session.system_prompt_override && (
          <Tooltip.Root>
            <Tooltip.Trigger
              render={
                <span
                  tabIndex={0}
                  className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-[var(--text-muted)] hover:bg-[var(--bg-hover)]"
                />
              }
            >
              <FileText className="h-3 w-3 shrink-0" />
              <span className="hidden sm:inline">
                {t("promptOverrideBadge")}
              </span>
            </Tooltip.Trigger>
            <Tooltip.Portal>
              <Tooltip.Positioner sideOffset={6} className="z-[80]">
                <Tooltip.Popup className="popover-surface max-h-[240px] max-w-[340px] overflow-y-auto whitespace-pre-wrap break-words rounded-md px-2 py-1 text-[11px]">
                  {session.system_prompt_override}
                </Tooltip.Popup>
              </Tooltip.Positioner>
            </Tooltip.Portal>
          </Tooltip.Root>
        )}
      </div>
    </header>
  );
}
