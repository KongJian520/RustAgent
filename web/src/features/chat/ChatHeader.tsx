import { useTranslation } from "react-i18next";
import { Tooltip } from "@base-ui/react/tooltip";
import { FileText, Folder } from "lucide-react";
import type { PresetInfo, SessionSummary } from "../../api/types";

interface ChatHeaderProps {
  session: SessionSummary;
  preset?: PresetInfo | null;
}

const STATUS_KEY: Record<
  SessionSummary["turn_status"],
  | "statusIdle"
  | "statusRunning"
  | "statusCompleted"
  | "statusCancelled"
  | "statusFailed"
> = {
  idle: "statusIdle",
  running: "statusRunning",
  completed: "statusCompleted",
  cancelled: "statusCancelled",
  failed: "statusFailed",
};

export function ChatHeader({ session, preset }: ChatHeaderProps) {
  const { t } = useTranslation();
  const presetName = preset?.name ?? session.preset_id;

  return (
    <header
      className="flex h-12 shrink-0 items-center justify-between gap-3 border-b px-5"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="truncate text-[13.5px] font-medium text-[var(--text-primary)]">
          {session.title || session.id}
        </span>
        <span
          className="rounded-full border px-2 py-0.5 text-[10.5px]"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-subtle)",
            color: "var(--text-muted)",
          }}
        >
          {t(STATUS_KEY[session.turn_status])}
        </span>
        {presetName && (
          <Tooltip.Root>
            <Tooltip.Trigger
              render={
                <span
                  tabIndex={0}
                  className="shrink-0 rounded-full border px-2 py-0.5 text-[10.5px]"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-subtle)",
                    color: "var(--text-muted)",
                  }}
                />
              }
            >
              {t("presetLabel", { name: presetName })}
            </Tooltip.Trigger>
            <Tooltip.Portal>
              <Tooltip.Positioner sideOffset={6} className="z-[80]">
                <Tooltip.Popup className="popover-surface max-w-[280px] rounded-md px-2 py-1 text-[11px]">
                  {preset?.description || t("presetLabel", { name: presetName })}
                </Tooltip.Popup>
              </Tooltip.Positioner>
            </Tooltip.Portal>
          </Tooltip.Root>
        )}
        {session.workspace_root && (
          <Tooltip.Root>
            <Tooltip.Trigger
              render={
                <span
                  tabIndex={0}
                  className="hidden min-w-0 max-w-[220px] items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px] sm:inline-flex"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-subtle)",
                    color: "var(--text-muted)",
                  }}
                />
              }
            >
              <Folder className="h-3 w-3 shrink-0" />
              <span className="truncate font-mono">
                {session.workspace_root}
              </span>
            </Tooltip.Trigger>
            <Tooltip.Portal>
              <Tooltip.Positioner sideOffset={6} className="z-[80]">
                <Tooltip.Popup className="popover-surface max-w-[360px] break-all rounded-md px-2 py-1 font-mono text-[11px]">
                  {session.workspace_root}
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
                  className="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px]"
                  style={{
                    borderColor: "var(--border-strong)",
                    background: "var(--bg-active)",
                    color: "var(--text-primary)",
                  }}
                />
              }
            >
              <FileText className="h-3 w-3 shrink-0" />
              <span>{t("promptOverrideBadge")}</span>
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
      <span
        className="hidden truncate font-mono text-[11px] sm:inline"
        style={{ color: "var(--text-muted)" }}
      >
        {session.provider_id} / {session.model}
      </span>
    </header>
  );
}
