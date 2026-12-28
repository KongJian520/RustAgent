import { useState, type FormEvent } from "react";
import type { ProviderResponse, SessionSummary } from "../../api/types";

interface SessionSidebarProps {
  sessions: SessionSummary[];
  activeSessionId: string | null;
  providers: ProviderResponse[];
  selectedProviderId: string;
  selectedModelId: string;
  loading: boolean;
  theme: "light" | "dark";
  onToggleTheme: () => void;
  onOpenSettings: () => void;
  onSelectProvider: (providerId: string) => void;
  onSelectModel: (modelId: string) => void;
  onSelectSession: (id: string) => void;
  onCreateSession: (id: string, title?: string) => Promise<void>;
  onDeleteSession: (id: string) => Promise<void>;
}

const STATUS_DOT: Record<SessionSummary["turn_status"], string> = {
  idle: "bg-[var(--text-muted)]/40",
  running: "bg-[var(--status-run)] animate-pulse",
  completed: "bg-[var(--status-run)]",
  cancelled: "bg-[var(--status-wait)]",
  failed: "bg-red-500",
};

export function SessionSidebar({
  sessions,
  activeSessionId,
  providers,
  selectedProviderId,
  selectedModelId,
  loading,
  theme,
  onToggleTheme,
  onOpenSettings,
  onSelectProvider,
  onSelectModel,
  onSelectSession,
  onCreateSession,
  onDeleteSession,
}: SessionSidebarProps) {
  const [creating, setCreating] = useState(false);
  const [showForm, setShowForm] = useState(false);
  const [newId, setNewId] = useState("");
  const [newTitle, setNewTitle] = useState("");

  const currentProvider = providers.find((p) => p.id === selectedProviderId);
  const models = currentProvider?.models.filter((m) => m.enabled) ?? [];

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    const id = newId.trim();
    if (!id) return;
    setCreating(true);
    try {
      await onCreateSession(id, newTitle.trim() || undefined);
      setNewId("");
      setNewTitle("");
      setShowForm(false);
    } finally {
      setCreating(false);
    }
  };

  return (
    <div className="flex h-full flex-col px-2 py-2">
      <div className="mb-3 flex items-center justify-between px-2">
        <span className="text-sm font-semibold tracking-tight text-[var(--text-primary)]">
          ai-harness
        </span>
        <button
          type="button"
          onClick={onToggleTheme}
          className="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          {theme === "light" ? "Dark" : "Light"}
        </button>
      </div>

      <button
        type="button"
        onClick={() => setShowForm((open) => !open)}
        className="mb-2 flex items-center justify-center gap-1.5 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-2 text-xs font-medium text-[var(--text-primary)] shadow-sm transition-colors hover:bg-[var(--bg-subtle)]"
      >
        <span>{showForm ? "Cancel" : "+ New Session"}</span>
      </button>

      {showForm && (
        <form
          onSubmit={(e) => void handleSubmit(e)}
          className="surface-card mb-3 space-y-2 rounded-xl p-2.5"
        >
          <input
            value={newId}
            onChange={(e) => setNewId(e.target.value)}
            placeholder="session id (e.g. demo-1)"
            required
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
          />
          <input
            value={newTitle}
            onChange={(e) => setNewTitle(e.target.value)}
            placeholder="optional title"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
          />
          <select
            aria-label="Provider"
            value={selectedProviderId}
            onChange={(e) => onSelectProvider(e.target.value)}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs text-[var(--text-primary)] outline-none"
          >
            {providers.length === 0 && <option value="">No providers</option>}
            {providers.map((provider) => (
              <option key={provider.id} value={provider.id}>
                {provider.name}
              </option>
            ))}
          </select>
          <select
            aria-label="Model"
            value={selectedModelId}
            onChange={(e) => onSelectModel(e.target.value)}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs text-[var(--text-primary)] outline-none"
          >
            {models.length === 0 && <option value="">No enabled models</option>}
            {models.map((model) => (
              <option key={model.id} value={model.id}>
                {model.name}
              </option>
            ))}
          </select>
          <button
            type="submit"
            disabled={creating || !selectedProviderId || !selectedModelId}
            className="w-full rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-medium text-[var(--accent-solid-text)] transition-opacity disabled:opacity-40"
          >
            {creating ? "Creating..." : "Create"}
          </button>
        </form>
      )}

      <div className="mb-1 px-2 text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
        Sessions
      </div>

      <div className="thin-scroll flex-1 space-y-0.5 overflow-y-auto pr-0.5">
        {loading && (
          <div className="px-2 py-3 text-xs text-[var(--text-muted)]">
            Loading sessions...
          </div>
        )}
        {!loading && sessions.length === 0 && (
          <div className="px-2 py-3 text-xs text-[var(--text-muted)]">
            No sessions yet.
          </div>
        )}
        {sessions.map((session) => {
          const active = session.id === activeSessionId;
          return (
            <div
              key={session.id}
              onClick={() => onSelectSession(session.id)}
              className={`group flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 py-2 transition-colors ${
                active
                  ? "bg-[var(--bg-active)] text-[var(--text-primary)]"
                  : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              }`}
            >
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={`h-1.5 w-1.5 shrink-0 rounded-full ${STATUS_DOT[session.turn_status]}`}
                />
                <div className="min-w-0">
                  <div className="truncate text-xs font-medium">
                    {session.title || session.id}
                  </div>
                  <div className="truncate text-[10px] text-[var(--text-muted)]">
                    {session.model}
                  </div>
                </div>
              </div>
              <button
                type="button"
                aria-label={`Delete ${session.id}`}
                onClick={(e) => {
                  e.stopPropagation();
                  void onDeleteSession(session.id);
                }}
                className="rounded px-1.5 py-0.5 text-[10px] text-[var(--text-muted)] opacity-0 transition-opacity hover:bg-[var(--bg-hover)] hover:text-red-500 group-hover:opacity-100"
              >
                ×
              </button>
            </div>
          );
        })}
      </div>

      <div className="mt-2 flex items-center justify-between border-t border-[var(--border-hairline)] px-2 pt-2">
        <span className="text-[11px] text-[var(--text-muted)]">
          V2 Workspace
        </span>
        <button
          type="button"
          onClick={onOpenSettings}
          className="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          Settings
        </button>
      </div>
    </div>
  );
}
