import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "@base-ui/react/dialog";
import {
  Lock,
  MessageSquare,
  Moon,
  Plus,
  Search,
  Settings,
  Sun,
} from "lucide-react";
import type { SessionSummary } from "../api/types";

interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  sessions: readonly SessionSummary[];
  activeSessionId: string | null;
  theme: "light" | "dark";
  authRequired: boolean;
  onNewChat: () => void;
  onOpenSettings: () => void;
  onToggleTheme: () => void;
  onSelectSession: (id: string) => void;
  onLock: () => Promise<void>;
}

interface PaletteEntry {
  id: string;
  group: "actions" | "sessions";
  label: string;
  hint?: string;
  searchText: string;
  icon: "new" | "settings" | "theme" | "lock" | "session";
  run: () => void;
}

export function CommandPalette({
  open,
  onOpenChange,
  sessions,
  activeSessionId,
  theme,
  authRequired,
  onNewChat,
  onOpenSettings,
  onToggleTheme,
  onSelectSession,
  onLock,
}: CommandPaletteProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!open) {
      setQuery("");
      setSelectedIndex(0);
      return;
    }
    const timer = window.setTimeout(() => inputRef.current?.focus(), 20);
    return () => window.clearTimeout(timer);
  }, [open]);

  const entries = useMemo<PaletteEntry[]>(() => {
    const closeAnd = (fn: () => void) => () => {
      onOpenChange(false);
      fn();
    };

    const actions: PaletteEntry[] = [
      {
        id: "action:new",
        group: "actions",
        label: t("newSession"),
        searchText: `${t("newSession")} new chat create`.toLowerCase(),
        icon: "new",
        run: closeAnd(onNewChat),
      },
      {
        id: "action:settings",
        group: "actions",
        label: t("settings"),
        searchText: `${t("settings")} settings config preferences`.toLowerCase(),
        icon: "settings",
        run: closeAnd(onOpenSettings),
      },
      {
        id: "action:theme",
        group: "actions",
        label:
          theme === "light"
            ? t("commandPaletteDarkTheme")
            : t("commandPaletteLightTheme"),
        searchText:
          `${t("commandPaletteDarkTheme")} ${t("commandPaletteLightTheme")} theme dark light`.toLowerCase(),
        icon: "theme",
        run: closeAnd(onToggleTheme),
      },
    ];

    if (authRequired) {
      actions.push({
        id: "action:lock",
        group: "actions",
        label: t("authSessionLockButton"),
        searchText: `${t("authSessionLockButton")} lock logout`.toLowerCase(),
        icon: "lock",
        run: closeAnd(() => void onLock()),
      });
    }

    const sessionEntries: PaletteEntry[] = sessions.map((session) => {
      const title = session.title || session.id;
      return {
        id: `session:${session.id}`,
        group: "sessions",
        label: title,
        hint:
          session.id === activeSessionId
            ? t("roadmapCurrent")
            : session.status === "archived"
              ? t("archivedSessions")
              : undefined,
        searchText: `${title} ${session.id} ${session.model}`.toLowerCase(),
        icon: "session",
        run: closeAnd(() => onSelectSession(session.id)),
      };
    });

    return [...actions, ...sessionEntries];
  }, [
    activeSessionId,
    authRequired,
    onLock,
    onNewChat,
    onOpenChange,
    onOpenSettings,
    onSelectSession,
    onToggleTheme,
    sessions,
    t,
    theme,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return entries.slice(0, 20);
    return entries.filter((item) => item.searchText.includes(q)).slice(0, 20);
  }, [entries, query]);

  const clampedIndex =
    filtered.length > 0 ? Math.min(selectedIndex, filtered.length - 1) : 0;

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (filtered.length === 0) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSelectedIndex((prev) => (prev + 1) % filtered.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setSelectedIndex((prev) => (prev - 1 + filtered.length) % filtered.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      filtered[clampedIndex]?.run();
    }
  };

  const renderIcon = (icon: PaletteEntry["icon"]) => {
    const cls = "h-3.5 w-3.5 shrink-0";
    if (icon === "new") return <Plus className={cls} />;
    if (icon === "settings") return <Settings className={cls} />;
    if (icon === "lock") return <Lock className={cls} />;
    if (icon === "theme") {
      return theme === "light" ? <Moon className={cls} /> : <Sun className={cls} />;
    }
    return <MessageSquare className={cls} />;
  };

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-[80] bg-black/30 transition-opacity duration-150 data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
        <Dialog.Popup
          className="fixed left-1/2 top-[18%] z-[85] w-[min(92vw,520px)] -translate-x-1/2 overflow-hidden rounded-2xl border shadow-2xl outline-none transition-[opacity,transform] duration-150 data-[ending-style]:scale-95 data-[ending-style]:opacity-0 data-[starting-style]:scale-95 data-[starting-style]:opacity-0"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        >
          <Dialog.Title className="sr-only">
            {t("commandPaletteTitle")}
          </Dialog.Title>
          <div
            className="flex items-center gap-2.5 border-b px-3.5 py-2.5"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <Search
              className="h-4 w-4 shrink-0"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              ref={inputRef}
              type="text"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setSelectedIndex(0);
              }}
              onKeyDown={handleKeyDown}
              placeholder={t("commandPalettePlaceholder")}
              className="w-full min-w-0 bg-transparent text-[13.5px] outline-none placeholder:text-[var(--text-muted)]"
            />
            <kbd
              className="shrink-0 rounded border px-1.5 py-0.5 font-mono text-[10px]"
              style={{
                borderColor: "var(--border-hairline)",
                color: "var(--text-muted)",
              }}
            >
              ESC
            </kbd>
          </div>

          <div className="thin-scroll max-h-[340px] overflow-y-auto p-1.5">
            {filtered.length === 0 ? (
              <div
                className="py-8 text-center text-[12.5px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("commandPaletteEmpty")}
              </div>
            ) : (
              filtered.map((entry, idx) => {
                const active = idx === clampedIndex;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    onMouseEnter={() => setSelectedIndex(idx)}
                    onClick={entry.run}
                    className="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[13px] transition-colors"
                    style={{
                      background: active ? "var(--bg-hover)" : "transparent",
                      color: "var(--text-primary)",
                    }}
                  >
                    <span style={{ color: "var(--text-muted)" }}>
                      {renderIcon(entry.icon)}
                    </span>
                    <span className="min-w-0 flex-1 truncate">
                      {entry.label}
                    </span>
                    {entry.hint && (
                      <span
                        className="shrink-0 text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {entry.hint}
                      </span>
                    )}
                  </button>
                );
              })
            )}
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
