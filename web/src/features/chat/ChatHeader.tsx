import type { SessionSummary } from "../../api/types";
import { turnStatusLabel, type Messages } from "../../i18n";
import type { ConnectionStatus } from "./chatReducer";

interface ChatHeaderProps {
  session: SessionSummary | null;
  connectionStatus: ConnectionStatus;
  lastDurableSeq: number;
  t: Messages;
  onStop: () => void;
  stopping: boolean;
}

const CONN_DOT: Record<ConnectionStatus, string> = {
  connecting: "bg-[var(--text-muted)]/50",
  open: "bg-[var(--status-run)]",
  reconnecting: "bg-[var(--status-wait)] animate-pulse",
};

export function ChatHeader({
  session,
  connectionStatus,
  lastDurableSeq,
  t,
  onStop,
  stopping,
}: ChatHeaderProps) {
  return (
    <header className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-[var(--border-hairline)] px-5">
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="truncate text-sm font-medium text-[var(--text-primary)]">
          {session ? session.title || session.id : t.workspace}
        </span>
        {session && (
          <>
            <span className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--text-muted)]">
              {turnStatusLabel(session.turn_status, t)}
            </span>
            <span className="hidden truncate text-[11px] text-[var(--text-muted)] sm:inline">
              {session.provider_id} / {session.model}
            </span>
          </>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-2.5">
        {session?.turn_status === "running" && (
          <button
            type="button"
            onClick={onStop}
            disabled={stopping}
            className="rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs font-medium text-red-600 transition-colors hover:bg-red-500/20 disabled:opacity-50 dark:text-red-400"
          >
            {stopping ? t.stopping : t.stop}
          </button>
        )}
        <span
          title={`SSE: ${connectionStatus}`}
          className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2 py-0.5 font-mono text-[10px] text-[var(--text-muted)]"
        >
          <span
            className={`h-1.5 w-1.5 rounded-full ${CONN_DOT[connectionStatus]}`}
          />
          seq {lastDurableSeq}
        </span>
      </div>
    </header>
  );
}
