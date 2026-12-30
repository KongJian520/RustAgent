import { Fragment, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Input } from "@base-ui/react/input";
import {
  ChevronRight,
  PanelLeftClose,
  Plus,
  Search,
  SlidersHorizontal,
} from "lucide-react";
import type { SessionSummary } from "../../api/types";
import { ScrollPane } from "../../components/ui/ScrollPane";
import { SessionListItem } from "./SessionListItem";
import {
  groupActiveSessions,
  sortSessionsByRecency,
  type SessionGroupKey,
} from "./sessionGroups";

interface SessionSidebarProps {
  sessions: SessionSummary[];
  activeSessionId: string | null;
  hasProvider: boolean;
  loading: boolean;
  onNewChat: () => void;
  onOpenSettings: () => void;
  onSelectSession: (id: string) => void;
  onDeleteSession: (id: string) => Promise<void>;
  onRenameSession: (id: string, title: string) => Promise<boolean>;
  onArchiveSession: (id: string, archived: boolean) => Promise<boolean>;
}

const GROUP_LABEL_KEY: Record<
  SessionGroupKey,
  "sessionGroupToday" | "sessionGroupYesterday" | "sessionGroupEarlier"
> = {
  today: "sessionGroupToday",
  yesterday: "sessionGroupYesterday",
  earlier: "sessionGroupEarlier",
};

function SidebarSkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-0.5">
      {["s1", "s2", "s3", "s4", "s5"].map((slot) => (
        <div
          key={slot}
          aria-hidden="true"
          className="flex h-8 items-center px-2.5"
        >
          <div className="h-3.5 w-full animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
        </div>
      ))}
    </div>
  );
}

export function SessionSidebar({
  sessions,
  activeSessionId,
  hasProvider,
  loading,
  onNewChat,
  onOpenSettings,
  onSelectSession,
  onDeleteSession,
  onRenameSession,
  onArchiveSession,
}: SessionSidebarProps) {
  const { t } = useTranslation();
  const [isMobile, setIsMobile] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth < 768 : false,
  );
  const [sidebarOpen, setSidebarOpen] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth >= 768 : true,
  );
  const [search, setSearch] = useState("");
  const [archivedOpen, setArchivedOpen] = useState(false);

  useEffect(() => {
    const mq = window.matchMedia("(max-width: 767px)");
    const onChange = (event: MediaQueryListEvent) => {
      setIsMobile(event.matches);
      if (event.matches) setSidebarOpen(false);
    };
    setIsMobile(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const regularSessions = useMemo(
    () => sessions.filter((session) => session.status !== "archived"),
    [sessions],
  );
  const archivedSessions = useMemo(
    () =>
      sortSessionsByRecency(
        sessions.filter((session) => session.status === "archived"),
      ),
    [sessions],
  );
  const hasThreads = regularSessions.length > 0;
  const searchQuery = hasThreads ? search : "";
  const isSearching = searchQuery.trim().length > 0;
  const groups = useMemo(
    () => groupActiveSessions(sessions, searchQuery),
    [sessions, searchQuery],
  );

  return (
    <>
      {isMobile && sidebarOpen && (
        <button
          type="button"
          aria-label={t("close")}
          onClick={() => setSidebarOpen(false)}
          className="fixed inset-0 z-30"
          style={{ background: "var(--scrim)" }}
        />
      )}
      <aside
        style={{
          width: sidebarOpen ? 252 : 60,
          background: "var(--bg-rail)",
          transition: "width 220ms cubic-bezier(0.22, 1, 0.36, 1)",
        }}
        className={
          isMobile && sidebarOpen
            ? "fixed inset-y-0 left-0 z-40 flex h-full shrink-0 select-none flex-col overflow-hidden shadow-xl"
            : "flex h-full shrink-0 select-none flex-col overflow-hidden"
        }
      >
      {/* Top spine row */}
      <div className="flex h-14 shrink-0 items-center gap-2 px-3">
        <Button
          type="button"
          onClick={() => setSidebarOpen((open) => !open)}
          className="bui-icon-btn flex h-9 w-9 shrink-0 items-center justify-center"
          aria-label={
            sidebarOpen ? t("collapseSidebar") : t("expandSidebar")
          }
        >
          <PanelLeftClose
            className="h-[17px] w-[17px] transition-transform duration-200"
            style={{ transform: sidebarOpen ? "scaleX(1)" : "scaleX(-1)" }}
          />
        </Button>

        {sidebarOpen && (
          <Button
            type="button"
            onClick={onNewChat}
            className="flex min-w-0 items-center gap-2 rounded-lg px-1.5 py-1 transition-colors hover:bg-[var(--bg-hover)]"
          >
            <span
              className="flex h-5 w-5 shrink-0 items-center justify-center rounded-[6px] text-[11px] font-semibold"
              style={{
                background: "var(--accent-solid)",
                color: "var(--accent-solid-text)",
              }}
            >
              H
            </span>
            <span className="truncate text-[14px] font-semibold tracking-tight">
              {t("appName")}
            </span>
          </Button>
        )}
      </div>

      {/* Independent full-row New Session button */}
      <div className="shrink-0 px-2.5 pb-1">
        <Button
          type="button"
          onClick={onNewChat}
          aria-label={t("newSession")}
          data-active={activeSessionId === null ? "true" : undefined}
          className={`flex h-8 w-full items-center gap-2 rounded-md text-[13px] font-medium text-[var(--text-primary)] transition-colors hover:bg-[var(--bg-hover)] data-[active=true]:bg-[var(--bg-active)] ${
            sidebarOpen ? "justify-start px-2.5" : "justify-center px-0"
          }`}
        >
          <Plus className="h-4 w-4 shrink-0" />
          {sidebarOpen && (
            <span className="truncate">{t("newSession")}</span>
          )}
        </Button>
      </div>

      {/* Thread list: search, date groups, archived section */}
      <ScrollPane
        className="min-h-0 flex-1"
        viewportClassName="h-full overflow-y-auto px-2.5 py-1"
        contentClassName="flex flex-col gap-0.5"
      >
        {sidebarOpen && (
          <>
            {hasThreads && (
              <div className="relative px-0.5 py-1">
                <Search
                  className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-[var(--text-muted)]"
                  aria-hidden="true"
                />
                <Input
                  type="search"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  aria-label={t("searchSessions")}
                  placeholder={t("searchSessions")}
                  className="h-8 w-full rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] pl-8 pr-2 text-sm text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)] focus:border-[var(--border-strong)]"
                />
              </div>
            )}

            {loading ? (
              <SidebarSkeleton label={t("loadingSessions")} />
            ) : (
              <>
                {groups.map((group) => (
                  <Fragment key={group.key}>
                    <div className="px-2.5 pb-1 pt-3 text-xs font-medium text-[var(--text-muted)]">
                      {t(GROUP_LABEL_KEY[group.key])}
                    </div>
                    {group.sessions.map((session) => (
                      <SessionListItem
                        key={session.id}
                        session={session}
                        active={session.id === activeSessionId}
                        onSelect={onSelectSession}
                        onRename={onRenameSession}
                        onArchive={onArchiveSession}
                        onDelete={onDeleteSession}
                      />
                    ))}
                  </Fragment>
                ))}

                {isSearching && groups.length === 0 && (
                  <div className="px-2.5 py-4 text-sm text-[var(--text-muted)]">
                    {t("noMatchingSessions")}
                  </div>
                )}

                {!isSearching && archivedSessions.length > 0 && (
                  <div className="mt-2 flex flex-col gap-0.5">
                    <Button
                      type="button"
                      aria-expanded={archivedOpen}
                      onClick={() => setArchivedOpen((open) => !open)}
                      className="flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-start text-xs font-medium text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      <ChevronRight
                        className={`h-3.5 w-3.5 shrink-0 transition-transform duration-200 motion-reduce:transition-none ${
                          archivedOpen ? "rotate-90" : ""
                        }`}
                        aria-hidden="true"
                      />
                      <span>
                        {t("archivedSessions", {
                          count: archivedSessions.length,
                        })}
                      </span>
                    </Button>
                    {archivedOpen && (
                      <div className="flex flex-col gap-0.5">
                        {archivedSessions.map((session) => (
                          <SessionListItem
                            key={session.id}
                            session={session}
                            active={session.id === activeSessionId}
                            onSelect={onSelectSession}
                            onRename={onRenameSession}
                            onArchive={onArchiveSession}
                            onDelete={onDeleteSession}
                          />
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </>
        )}
      </ScrollPane>

      {/* Bottom spine action: Settings only (Language & Theme live in Settings -> General) */}
      <div
        className="shrink-0 border-t px-3 py-2.5"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <Button
          type="button"
          onClick={onOpenSettings}
          aria-label={t("settings")}
          className="bui-nav-item flex h-9 w-full items-center text-[12.5px]"
          style={{ color: "var(--text-secondary)" }}
        >
          <span className="relative flex h-9 w-9 shrink-0 items-center justify-center">
            <SlidersHorizontal className="h-4 w-4" />
            {!hasProvider && (
              <span
                className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full ring-2"
                style={{
                  background: "var(--status-error)",
                  ["--tw-ring-color" as string]: "var(--bg-rail)",
                }}
              />
            )}
          </span>
          {sidebarOpen && (
            <span className="truncate pr-2">{t("settings")}</span>
          )}
        </Button>
      </div>
    </aside>
    </>
  );
}
