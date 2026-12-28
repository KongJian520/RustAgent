import { useTranslation } from "react-i18next";
import type { SessionSummary } from "../../api/types";

interface ChatHeaderProps {
  session: SessionSummary;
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

export function ChatHeader({ session }: ChatHeaderProps) {
  const { t } = useTranslation();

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
