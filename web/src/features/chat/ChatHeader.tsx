import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Popover } from "@base-ui/react/popover";
import { Tooltip } from "@base-ui/react/tooltip";
import {
  Check,
  FileText,
  Folder,
  FolderPlus,
  GitBranch,
  Plus,
  Trash2,
} from "lucide-react";
import { updateSession } from "../../api/sessions";
import type { SessionSummary, TodoList } from "../../api/types";
import { TodoHeaderPopover } from "./TodoBar";

interface ChatHeaderProps {
  session: SessionSummary;
  nodeCount?: number;
  branchCount?: number;
  onOpenRoadmap?: () => void;
  todos?: TodoList | null;
  todosOpen?: boolean;
  onTodosOpenChange?: (open: boolean) => void;
  onClearTodos?: () => Promise<void> | void;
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

export function ChatHeader({
  session,
  nodeCount = 0,
  branchCount = 0,
  onOpenRoadmap,
  todos,
  todosOpen = false,
  onTodosOpenChange,
  onClearTodos,
}: ChatHeaderProps) {
  const { t } = useTranslation();
  const [copiedPath, setCopiedPath] = useState(false);
  const [extraRoots, setExtraRoots] = useState<string[]>(
    session.extra_roots ?? [],
  );
  const [draftRoot, setDraftRoot] = useState("");
  const [savingRoots, setSavingRoots] = useState(false);
  const [rootsError, setRootsError] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    void session.id;
    setExtraRoots(session.extra_roots ?? []);
    setRootsError(null);
  }, [session.id, session.extra_roots]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const persistExtraRoots = async (nextRoots: string[]) => {
    setSavingRoots(true);
    setRootsError(null);
    try {
      const updated = await updateSession(session.id, {
        extra_roots: nextRoots,
      });
      setExtraRoots(updated.extra_roots ?? nextRoots);
    } catch (err) {
      setRootsError(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingRoots(false);
    }
  };

  const handleAddExtraRoot = async () => {
    const trimmed = draftRoot.trim();
    if (!trimmed) return;
    if (extraRoots.includes(trimmed)) {
      setDraftRoot("");
      return;
    }
    setDraftRoot("");
    await persistExtraRoots([...extraRoots, trimmed]);
  };

  const handleRemoveExtraRoot = async (target: string) => {
    await persistExtraRoots(extraRoots.filter((item) => item !== target));
  };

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
                    color: "var(--status-error)",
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
        {onTodosOpenChange && (
          <TodoHeaderPopover
            todos={todos}
            open={todosOpen}
            onOpenChange={onTodosOpenChange}
            onClear={onClearTodos}
          />
        )}
        {onOpenRoadmap && (
          <Button
            type="button"
            onClick={onOpenRoadmap}
            aria-label={t("roadmapTitle")}
            title={t("roadmapTitle")}
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
            style={{
              color:
                branchCount > 1
                  ? "var(--text-primary)"
                  : "var(--text-muted)",
            }}
          >
            <GitBranch
              className="h-3 w-3 shrink-0"
              style={
                branchCount > 1 ? { color: "var(--accent-warm)" } : undefined
              }
            />
            <span>{t("roadmapButton")}</span>
            {nodeCount > 0 && (
              <span
                className="font-mono text-[10px]"
                style={{
                  color:
                    branchCount > 1
                      ? "var(--accent-warm)"
                      : "var(--text-muted)",
                }}
              >
                {branchCount > 1 ? branchCount : nodeCount}
              </span>
            )}
          </Button>
        )}
        <Popover.Root>
          <Popover.Trigger
            render={
              <Button
                type="button"
                className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
              />
            }
          >
            <FolderPlus className="h-3 w-3 shrink-0" />
            <span className="hidden sm:inline">
              {t("sessionWorkspaceButton")}
            </span>
            {extraRoots.length > 0 && (
              <span
                className="rounded-full px-1.5 text-[10px] font-medium"
                style={{
                  background: "var(--bg-subtle)",
                  color: "var(--text-secondary)",
                }}
              >
                +{extraRoots.length}
              </span>
            )}
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Positioner sideOffset={6} align="end" className="z-[80]">
              <Popover.Popup className="popover-surface w-[min(92vw,360px)] space-y-2.5 rounded-xl p-3 text-[12px]">
                <div>
                  <div className="font-medium text-[var(--text-primary)]">
                    {t("sessionExtraRootsTitle")}
                  </div>
                  <p
                    className="mt-0.5 text-[11px] leading-relaxed"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {t("sessionExtraRootsDesc")}
                  </p>
                </div>

                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    value={draftRoot}
                    disabled={savingRoots || session.status === "archived"}
                    onChange={(e) => setDraftRoot(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void handleAddExtraRoot();
                      }
                    }}
                    placeholder={t("workspaceAllowlistPlaceholder")}
                    className="h-7 min-w-0 flex-1 rounded-md border px-2 font-mono text-[11.5px] outline-none"
                    style={{
                      borderColor: "var(--border-strong)",
                      background: "var(--bg-canvas)",
                      color: "var(--text-primary)",
                    }}
                  />
                  <Button
                    type="button"
                    disabled={
                      savingRoots ||
                      session.status === "archived" ||
                      !draftRoot.trim()
                    }
                    onClick={() => void handleAddExtraRoot()}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[11px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
                    style={{
                      background: "var(--accent-solid)",
                      color: "var(--accent-solid-text)",
                    }}
                  >
                    <Plus className="h-3 w-3" />
                    <span>{t("addDirectory")}</span>
                  </Button>
                </div>

                {rootsError && (
                  <div className="text-[11px] text-[var(--status-error)]">
                    {rootsError}
                  </div>
                )}

                {extraRoots.length === 0 ? (
                  <div
                    className="rounded-md border border-dashed px-2.5 py-1.5 text-[11px]"
                    style={{
                      borderColor: "var(--border-hairline)",
                      color: "var(--text-muted)",
                    }}
                  >
                    {t("sessionExtraRootsEmpty")}
                  </div>
                ) : (
                  <ul className="max-h-44 space-y-1 overflow-y-auto">
                    {extraRoots.map((root) => (
                      <li
                        key={root}
                        className="flex items-center justify-between gap-2 rounded-md border px-2 py-1"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-canvas)",
                        }}
                      >
                        <span className="min-w-0 truncate font-mono text-[11px] text-[var(--text-primary)]">
                          {root}
                        </span>
                        <Button
                          type="button"
                          disabled={
                            savingRoots || session.status === "archived"
                          }
                          aria-label={t("remove")}
                          onClick={() => void handleRemoveExtraRoot(root)}
                          className="bui-icon-btn flex h-5 w-5 shrink-0 items-center justify-center rounded text-[var(--text-muted)] hover:text-[var(--status-error)] disabled:opacity-40"
                        >
                          <Trash2 className="h-3 w-3" />
                        </Button>
                      </li>
                    ))}
                  </ul>
                )}
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
        {session.system_prompt_override && (
          <Tooltip.Root>
            <Tooltip.Trigger
              render={
                <button
                  type="button"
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
