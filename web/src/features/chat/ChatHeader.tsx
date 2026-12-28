import type { SessionSummary } from "../../api/types";

interface ChatHeaderProps {
  session: SessionSummary | null;
  onStop: () => void;
  stopping: boolean;
}

export function ChatHeader({ session, onStop, stopping }: ChatHeaderProps) {
  return (
    <header className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-[var(--border-hairline)] px-5">
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="truncate text-sm font-medium text-[var(--text-primary)]">
          {session ? session.title || session.id : "Workspace"}
        </span>
        {session && (
          <>
            <span className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--text-muted)]">
              {session.turn_status}
            </span>
            <span className="hidden truncate text-[11px] text-[var(--text-muted)] sm:inline">
              {session.provider_id} / {session.model}
            </span>
          </>
        )}
      </div>

      {session?.turn_status === "running" && (
        <button
          type="button"
          onClick={onStop}
          disabled={stopping}
          className="rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs font-medium text-red-600 transition-colors hover:bg-red-500/20 disabled:opacity-50 dark:text-red-400"
        >
          {stopping ? "Stopping..." : "Stop"}
        </button>
      )}
    </header>
  );
}
