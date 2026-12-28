import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Tooltip } from "@base-ui/react/tooltip";
import { AnimatePresence, motion } from "motion/react";
import { PanelLeftClose, Plus, SlidersHorizontal, Trash2 } from "lucide-react";
import type { SessionSummary } from "../../api/types";
import { ScrollPane } from "../../components/ui/ScrollPane";

interface SessionSidebarProps {
  sessions: SessionSummary[];
  activeSessionId: string | null;
  hasProvider: boolean;
  loading: boolean;
  onNewChat: () => void;
  onOpenSettings: () => void;
  onSelectSession: (id: string) => void;
  onDeleteSession: (id: string) => Promise<void>;
}

const STATUS_DOT: Record<
  SessionSummary["turn_status"],
  { color: string; pulse: boolean }
> = {
  idle: { color: "var(--text-muted)", pulse: false },
  running: { color: "var(--status-run)", pulse: true },
  completed: { color: "var(--status-run)", pulse: false },
  cancelled: { color: "var(--status-wait)", pulse: false },
  failed: { color: "#dc2626", pulse: false },
};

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

export function SessionSidebar({
  sessions,
  activeSessionId,
  hasProvider,
  loading,
  onNewChat,
  onOpenSettings,
  onSelectSession,
  onDeleteSession,
}: SessionSidebarProps) {
  const { t } = useTranslation();
  const [sidebarOpen, setSidebarOpen] = useState(true);

  const activeList = sessions.filter((s) => s.turn_status === "running");
  const historyList = sessions.filter((s) => s.turn_status !== "running");

  const renderGroup = (label: string, list: SessionSummary[]) => {
    if (list.length === 0) return null;
    return (
      <div>
        <div
          className="px-2.5 pb-1 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          {label}
        </div>
        <div className="space-y-0.5">
          <AnimatePresence initial={false}>
            {list.map((session) => {
              const active = session.id === activeSessionId;
              const dot = STATUS_DOT[session.turn_status];
              return (
                <motion.div
                  key={session.id}
                  layout
                  initial={{ opacity: 0, x: -6 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={{ opacity: 0, x: -10, height: 0 }}
                  transition={{ duration: 0.14 }}
                  data-active={active}
                  className="bui-nav-item group flex items-start gap-1 pr-1"
                >
                  <Button
                    type="button"
                    onClick={() => onSelectSession(session.id)}
                    className="flex min-w-0 flex-1 items-start gap-2.5 px-2.5 py-2 text-left"
                  >
                    <Tooltip.Root>
                      <Tooltip.Trigger
                        render={
                          <span
                            tabIndex={0}
                            aria-label={t(STATUS_KEY[session.turn_status])}
                            className={`mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full ${
                              dot.pulse ? "dot-pulse" : ""
                            }`}
                            style={{ background: dot.color }}
                          />
                        }
                      />
                      <Tooltip.Portal>
                        <Tooltip.Positioner sideOffset={6} className="z-[80]">
                          <Tooltip.Popup className="popover-surface rounded-md px-2 py-1 text-[11px]">
                            {t(STATUS_KEY[session.turn_status])}
                          </Tooltip.Popup>
                        </Tooltip.Positioner>
                      </Tooltip.Portal>
                    </Tooltip.Root>
                    <div className="min-w-0 flex-1">
                      <div
                        className="truncate text-[13px]"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {session.title || session.id}
                      </div>
                      <div
                        className="mt-0.5 truncate text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {session.model}
                      </div>
                    </div>
                  </Button>
                  <Button
                    type="button"
                    aria-label={t("deleteSessionLabel", { id: session.id })}
                    onClick={(e) => {
                      e.stopPropagation();
                      void onDeleteSession(session.id);
                    }}
                    className="bui-icon-btn mt-1.5 flex h-6 w-6 shrink-0 items-center justify-center opacity-0 transition-opacity focus:opacity-100 group-hover:opacity-100"
                    style={{ color: "var(--text-muted)" }}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </motion.div>
              );
            })}
          </AnimatePresence>
        </div>
      </div>
    );
  };

  return (
    <aside
      style={{
        width: sidebarOpen ? 252 : 60,
        background: "var(--bg-rail)",
        transition: "width 220ms cubic-bezier(0.22, 1, 0.36, 1)",
      }}
      className="flex h-full shrink-0 select-none flex-col overflow-hidden"
    >
      {/* Top spine row */}
      <div className="flex h-14 shrink-0 items-center gap-2 px-3">
        <Button
          type="button"
          onClick={() => setSidebarOpen((open) => !open)}
          className="bui-icon-btn flex h-9 w-9 shrink-0 items-center justify-center"
          aria-label={sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}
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

      {/* Primary action: New Chat -> jump straight to Welcome stage */}
      <div className="shrink-0 px-3 pb-2">
        <Button
          type="button"
          onClick={onNewChat}
          data-active={activeSessionId === null}
          className="bui-nav-item flex h-9 w-full items-center text-[13px] font-medium"
          style={{ color: "var(--text-primary)" }}
        >
          <span className="flex h-9 w-9 shrink-0 items-center justify-center">
            <Plus className="h-4 w-4" />
          </span>
          {sidebarOpen && (
            <span className="truncate pr-2">
              {t("newSession").replace(/^\+\s*/, "")}
            </span>
          )}
        </Button>
      </div>

      {/* Session list */}
      <ScrollPane
        className="min-h-0 flex-1"
        viewportClassName="h-full overflow-y-auto px-2.5 py-1"
        contentClassName="space-y-4"
      >
        {sidebarOpen && (
          <>
            {loading && (
              <div
                className="px-3 py-6 text-center text-[12px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("loadingSessions")}
              </div>
            )}
            {!loading && sessions.length === 0 && (
              <div
                className="px-3 py-8 text-center text-[12px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("noSessions")}
              </div>
            )}
            {!loading && renderGroup(t("statusRunning"), activeList)}
            {!loading && renderGroup(t("sessionsHeading"), historyList)}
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
          className="bui-nav-item flex h-9 w-full items-center text-[12.5px]"
          style={{ color: "var(--text-secondary)" }}
        >
          <span className="relative flex h-9 w-9 shrink-0 items-center justify-center">
            <SlidersHorizontal className="h-4 w-4" />
            <span
              className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full ring-2"
              style={{
                background: hasProvider ? "var(--status-run)" : "#dc2626",
                ["--tw-ring-color" as string]: "var(--bg-rail)",
              }}
            />
          </span>
          {sidebarOpen && (
            <span className="truncate pr-2">{t("settings")}</span>
          )}
        </Button>
      </div>
    </aside>
  );
}
