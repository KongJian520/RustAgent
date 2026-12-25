import { useEffect, useMemo, useRef, useState, type FC } from "react";
import {
  ComposerPrimitive,
  unstable_useSlashCommandAdapter,
  type Unstable_SlashCommand,
} from "@assistant-ui/react";
import {
  LexicalComposerInput,
  type DirectiveChipProps,
} from "@assistant-ui/react-lexical";
import {
  Activity,
  AlignCenter,
  AlignRight,
  ArrowUp,
  ChevronDown,
  ChevronUp,
  Clock,
  Compass,
  Cpu,
  FileCheck2,
  GitFork,
  Lightbulb,
  MessageSquare,
  Network,
  Paperclip,
  Pin,
  Radar,
  Settings2,
  Square,
} from "lucide-react";
import {
  ComposerAttachmentsStrip,
  ContextMeter,
  ModelSelector,
  ThreadView,
  useWorkbenchStore,
  type SteerIntent,
  type WorkbenchSession,
} from "@ai-harness/workbench-core";
import { getCandidateFlags } from "../types";
import { BlackboardGraph } from "./BlackboardGraph";
import { EvidenceAssetLedgerView } from "./EvidenceAssetLedgerView";
import { FlagReviewBar } from "./FlagReviewBar";
import { ParallelBattleTree } from "./ParallelBattleTree";
import { TimelineGanttView } from "./TimelineGanttView";

export type SolveViewMode = "tree" | "dag" | "timeline" | "ledger";

type DockAlign = "right" | "center";
type DockWidth = "standard" | "wide";

interface FloatingChatPrefs {
  align: DockAlign;
  width: DockWidth;
  hoverExpand: boolean;
}

const PREFS_STORAGE_KEY = "rustagent:floating-chat-prefs:v1";

const DEFAULT_PREFS: FloatingChatPrefs = {
  align: "right",
  width: "standard",
  hoverExpand: true,
};

function loadFloatingChatPrefs(): FloatingChatPrefs {
  try {
    const raw = window.localStorage.getItem(PREFS_STORAGE_KEY);
    if (!raw) return DEFAULT_PREFS;
    const parsed = JSON.parse(raw) as Partial<FloatingChatPrefs>;
    return {
      align: parsed.align === "center" ? "center" : "right",
      width: parsed.width === "wide" ? "wide" : "standard",
      hoverExpand: typeof parsed.hoverExpand === "boolean" ? parsed.hoverExpand : true,
    };
  } catch {
    return DEFAULT_PREFS;
  }
}

function saveFloatingChatPrefs(prefs: FloatingChatPrefs) {
  try {
    window.localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // Ignore storage quota or private-mode errors
  }
}

interface IntentMeta {
  intent: SteerIntent;
  shortLabel: string;
  label: string;
  accentBg: string;
  accentColor: string;
}

const INTENT_META: Record<SteerIntent, IntentMeta> = {
  hint: {
    intent: "hint",
    shortLabel: "Hint",
    label: "线索 Hint",
    accentBg: "rgba(217, 119, 6, 0.12)",
    accentColor: "#b45309",
  },
  dispatch: {
    intent: "dispatch",
    shortLabel: "派发",
    label: "派发步骤",
    accentBg: "rgba(37, 99, 235, 0.12)",
    accentColor: "#2563eb",
  },
  progress: {
    intent: "progress",
    shortLabel: "进度",
    label: "询问进度",
    accentBg: "rgba(22, 163, 74, 0.12)",
    accentColor: "#15803d",
  },
};

interface SolveWarRoomViewProps {
  session: WorkbenchSession;
  viewMode: SolveViewMode;
  chatOpen: boolean;
  focusNodeId?: string;
  onSetViewMode: (mode: SolveViewMode) => void;
  onSetChatOpen: (open: boolean) => void;
  onFocusNodeChange: (nodeId?: string) => void;
  onInspectInDag: (nodeId: string) => void;
}

export function SolveWarRoomView({
  session,
  viewMode,
  chatOpen,
  focusNodeId,
  onSetViewMode,
  onSetChatOpen,
  onFocusNodeChange,
  onInspectInDag,
}: SolveWarRoomViewProps) {
  const { stopSession, interjectMode, setInterjectMode } = useWorkbenchStore();

  // Persistent floating dock preferences in localStorage
  const [prefs, setPrefs] = useState<FloatingChatPrefs>(() => loadFloatingChatPrefs());
  const updatePrefs = (patch: Partial<FloatingChatPrefs>) => {
    setPrefs((prev) => {
      const next = { ...prev, ...patch };
      saveFloatingChatPrefs(next);
      return next;
    });
  };

  // Dock interaction states (chatOpen from parent acts as pinned state)
  const pinned = chatOpen;
  const setPinned = onSetChatOpen;
  const [hovered, setHovered] = useState(false);
  const [inputFocused, setInputFocused] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);

  const leaveTimerRef = useRef<number | null>(null);
  const composerInputRef = useRef<HTMLDivElement | null>(null);
  const settingsRef = useRef<HTMLDivElement | null>(null);

  const clearLeaveTimer = () => {
    if (leaveTimerRef.current !== null) {
      window.clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = null;
    }
  };

  useEffect(() => {
    return () => clearLeaveTimer();
  }, []);

  // Close settings popover on outside click
  useEffect(() => {
    if (!settingsOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (settingsRef.current && !settingsRef.current.contains(e.target as Node)) {
        setSettingsOpen(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    return () => window.removeEventListener("mousedown", handlePointerDown);
  }, [settingsOpen]);

  // Native assistant-ui Slash Commands adapter (per-message atomic inline chip via Lexical)
  const slashCommands = useMemo<readonly Unstable_SlashCommand[]>(
    () => [
      {
        id: "hint",
        label: "/hint",
        description: "线索 Hint · 实时注入 SessionInbox，不打断当前步骤",
        execute: () => {},
      },
      {
        id: "dispatch",
        label: "/dispatch",
        description: "派发步骤 · 高优派发一条新的执行步骤",
        execute: () => {},
      },
      {
        id: "progress",
        label: "/progress",
        description: "询问进度 · 汇总当前黑板进展与已确认事实",
        execute: () => {},
      },
    ],
    [],
  );

  const slash = unstable_useSlashCommandAdapter({
    commands: slashCommands,
  });

  const isExpanded =
    pinned || (prefs.hoverExpand && hovered) || inputFocused || settingsOpen;

  const isRunning = session.status === "running";
  const intentNodes = session.board.intentNodes ?? [];
  const activeWorkers = intentNodes.filter((i) => i.status === "claimed");
  const waitingLanes = session.board.lanes.filter((l) => l.status === "waiting");
  const flags = getCandidateFlags(session);
  const pendingFlags = flags.filter((f) => f.status === "pending").length;

  const inputPlaceholder =
    isRunning && interjectMode === "wait"
      ? "等待当前任务完成后输入，或在右上角设置切换为「直接插嘴」…"
      : "输入线索注入 SessionInbox，或输入 / 派发步骤・询问进度…";

  const handleDockMouseEnter = () => {
    clearLeaveTimer();
    if (prefs.hoverExpand) {
      setHovered(true);
    }
  };

  const handleDockMouseLeave = () => {
    clearLeaveTimer();
    leaveTimerRef.current = window.setTimeout(() => {
      setHovered(false);
    }, 240);
  };

  const handleCollapseImmediate = () => {
    clearLeaveTimer();
    setPinned(false);
    setHovered(false);
    setSettingsOpen(false);
    setInputFocused(false);
    (document.activeElement as HTMLElement | null)?.blur?.();
  };

  const dockWidthClass =
    prefs.width === "wide"
      ? "w-[min(780px,calc(100vw-32px))]"
      : "w-[min(620px,calc(100vw-32px))]";

  const dockPositionStyle =
    prefs.align === "center"
      ? { left: "50%", right: "auto", transform: "translateX(-50%)" }
      : { left: "auto", right: "16px", transform: "translateX(0)" };

  const renderIntentIcon = (intent: SteerIntent, className = "w-3.5 h-3.5") => {
    if (intent === "dispatch") return <Compass className={className} />;
    if (intent === "progress") return <Radar className={className} />;
    return <Lightbulb className={className} />;
  };

  const SlashDirectiveChip: FC<DirectiveChipProps> = useMemo(
    () =>
      function SlashDirectiveChipInner({ directiveId, label }) {
        const intentKey: SteerIntent =
          directiveId === "dispatch" || directiveId === "progress" ? directiveId : "hint";
        const meta = INTENT_META[intentKey];
        return (
          <span
            className="inline-flex items-center gap-1 px-1.5 py-0.5 mx-0.5 rounded-md text-[11.5px] font-medium align-baseline select-none"
            style={{ background: meta.accentBg, color: meta.accentColor }}
          >
            {intentKey === "dispatch" ? (
              <Compass className="w-3 h-3" />
            ) : intentKey === "progress" ? (
              <Radar className="w-3 h-3" />
            ) : (
              <Lightbulb className="w-3 h-3" />
            )}
            <span>{label}</span>
          </span>
        );
      },
    [],
  );

  return (
    <div className="flex-1 min-h-0 flex flex-col relative overflow-hidden">
      {/* Top War Room telemetry, view toggle & worker status strip */}
      <div
        className="px-4 py-2 border-b flex items-center justify-between gap-3 shrink-0 flex-wrap"
        style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2 flex-wrap min-w-0">
          {/* Tree / DAG 1-click switcher */}
          <div
            className="inline-flex p-0.5 rounded-lg border text-[11.5px] font-medium"
            style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
          >
            <button
              type="button"
              onClick={() => onSetViewMode("tree")}
              className="px-2.5 py-1 rounded-md flex items-center gap-1.5 transition-colors"
              style={
                viewMode === "tree"
                  ? { background: "var(--bg-surface)", color: "var(--text-primary)", boxShadow: "0 1px 2px rgba(0,0,0,0.06)" }
                  : { color: "var(--text-muted)" }
              }
            >
              <GitFork className="w-3.5 h-3.5" />
              <span>并行作战树</span>
            </button>
            <button
              type="button"
              onClick={() => onSetViewMode("dag")}
              className="px-2.5 py-1 rounded-md flex items-center gap-1.5 transition-colors"
              style={
                viewMode === "dag"
                  ? { background: "var(--bg-surface)", color: "var(--text-primary)", boxShadow: "0 1px 2px rgba(0,0,0,0.06)" }
                  : { color: "var(--text-muted)" }
              }
            >
              <Network className="w-3.5 h-3.5" />
              <span>黑板图谱</span>
            </button>
            <button
              type="button"
              onClick={() => onSetViewMode("timeline")}
              className="px-2.5 py-1 rounded-md flex items-center gap-1.5 transition-colors"
              style={
                viewMode === "timeline"
                  ? { background: "var(--bg-surface)", color: "var(--text-primary)", boxShadow: "0 1px 2px rgba(0,0,0,0.06)" }
                  : { color: "var(--text-muted)" }
              }
            >
              <Clock className="w-3.5 h-3.5" />
              <span>时间轴泳道</span>
            </button>
            <button
              type="button"
              onClick={() => onSetViewMode("ledger")}
              className="px-2.5 py-1 rounded-md flex items-center gap-1.5 transition-colors"
              style={
                viewMode === "ledger"
                  ? { background: "var(--bg-surface)", color: "var(--text-primary)", boxShadow: "0 1px 2px rgba(0,0,0,0.06)" }
                  : { color: "var(--text-muted)" }
              }
            >
              <FileCheck2 className="w-3.5 h-3.5" />
              <span>证据与资产</span>
            </button>
          </div>

          <span
            className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md text-[11.5px] font-mono"
            style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
          >
            <Activity className="w-3 h-3" />
            Rev {session.board.revision ?? session.step} · {session.progress}%
          </span>

          {activeWorkers.length > 0 && (
            <div className="hidden lg:flex items-center gap-1.5 flex-wrap">
              {activeWorkers.map((w) => (
                <span
                  key={w.id}
                  className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-mono"
                  style={{ background: "rgba(59, 130, 246, 0.12)", color: "#2563eb" }}
                  title={w.description}
                >
                  <span className="w-1.5 h-1.5 rounded-full bg-blue-500 dot-pulse" />
                  <Cpu className="w-3 h-3" />
                  <span>{w.worker || w.lane || w.id}</span>
                </span>
              ))}
            </div>
          )}

          {waitingLanes.length > 0 && (
            <span
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-mono"
              style={{ background: "rgba(217, 119, 6, 0.14)", color: "#b45309" }}
            >
              {waitingLanes.length} 条泳道等待中
            </span>
          )}
        </div>

        <button
          type="button"
          onClick={() => {
            if (pinned) {
              handleCollapseImmediate();
            } else {
              setPinned(true);
            }
          }}
          className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium flex items-center gap-1.5 shrink-0 transition-colors"
          style={{
            background: pinned ? "var(--accent-solid)" : "var(--bg-subtle)",
            color: pinned ? "var(--accent-solid-text)" : "var(--text-primary)",
            borderColor: pinned ? "transparent" : "var(--border-hairline)",
          }}
        >
          <MessageSquare className="w-3.5 h-3.5" />
          <span>{pinned ? "取消固定浮窗" : "固定对话浮窗"}</span>
          <span
            className="font-mono text-[10.5px] px-1.5 rounded-full"
            style={{
              background: pinned ? "rgba(255,255,255,0.18)" : "var(--bg-active)",
            }}
          >
            {session.messages.length}
          </span>
        </button>
      </div>

      {/* Main Full-Canvas View (Battle Tree / DAG / Timeline Gantt / Evidence Ledger) */}
      <div className="flex-1 min-h-0 flex flex-col relative">
        {/* Floating compact FlagReviewBar in DAG & Timeline modes (Tree embeds it in Aggregation; Ledger has its own Flags tab) */}
        {(viewMode === "dag" || viewMode === "timeline") && <FlagReviewBar flags={flags} floating />}

        {viewMode === "tree" ? (
          <ParallelBattleTree session={session} onInspectInDag={onInspectInDag} />
        ) : viewMode === "timeline" ? (
          <TimelineGanttView session={session} onInspectInDag={onInspectInDag} />
        ) : viewMode === "ledger" ? (
          <EvidenceAssetLedgerView session={session} onInspectInDag={onInspectInDag} />
        ) : (
          <BlackboardGraph
            board={session.board}
            sessionTitle={session.title}
            sessionUrl={session.url}
            messages={session.messages}
            candidateFlags={flags}
            focusNodeId={focusNodeId}
            onFocusNodeChange={onFocusNodeChange}
          />
        )}

        {/* Style A: Unified Curtain Floating Chat Dock (Fixed Full-Length Bottom Bar + Upward Smooth Expansion) */}
        <div
          className={`pointer-events-none absolute bottom-4 z-30 ${dockWidthClass}`}
          style={{
            ...dockPositionStyle,
            maxWidth: "calc(100% - 24px)",
            transition: "width 280ms cubic-bezier(0.22, 1, 0.36, 1)",
          }}
        >
          <div
            onMouseEnter={handleDockMouseEnter}
            onMouseLeave={handleDockMouseLeave}
            className="pointer-events-auto relative flex flex-col border"
            style={{
              borderRadius: isExpanded ? "20px" : "26px",
              background: isExpanded
                ? "color-mix(in srgb, var(--bg-canvas) 94%, transparent)"
                : "color-mix(in srgb, var(--bg-surface) 92%, transparent)",
              backdropFilter: "blur(18px)",
              WebkitBackdropFilter: "blur(18px)",
              borderColor: "var(--border-strong)",
              boxShadow: isExpanded
                ? "0 20px 50px -12px rgba(15, 23, 42, 0.22), 0 4px 16px -4px rgba(15, 23, 42, 0.08)"
                : "var(--shadow-popover)",
              transition:
                "border-radius 320ms cubic-bezier(0.22, 1, 0.36, 1), background-color 260ms ease, box-shadow 320ms cubic-bezier(0.22, 1, 0.36, 1)",
            }}
          >
            {/* Upper Curtain Drawer (Persistent DOM for smooth CSS transition) */}
            <div
              aria-hidden={!isExpanded}
              className="overflow-hidden rounded-t-[20px]"
              style={{
                maxHeight: isExpanded ? "min(62vh, calc(100vh - 208px))" : "0px",
                opacity: isExpanded ? 1 : 0,
                transform: isExpanded ? "translateY(0)" : "translateY(10px)",
                pointerEvents: isExpanded ? "auto" : "none",
                transition:
                  "max-height 360ms cubic-bezier(0.22, 1, 0.36, 1), opacity 240ms cubic-bezier(0.22, 1, 0.36, 1), transform 320ms cubic-bezier(0.22, 1, 0.36, 1)",
              }}
            >
              <div
                className="flex flex-col"
                style={{ height: "min(62vh, calc(100vh - 208px))" }}
              >
                {/* Expanded Header: Title + Model/Context + Pin + Settings + Collapse */}
                <div
                  className="h-11 px-3.5 border-b flex items-center justify-between gap-2 shrink-0 relative"
                  style={{
                    background: "color-mix(in srgb, var(--bg-surface) 88%, transparent)",
                    borderColor: "var(--border-hairline)",
                  }}
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <MessageSquare
                      className="w-3.5 h-3.5 shrink-0"
                      style={{ color: "var(--text-secondary)" }}
                    />
                    <span className="text-[12.5px] font-semibold truncate">
                      作战对话与干预流
                    </span>
                    <span
                      className="font-mono text-[10.5px] px-1.5 py-0.5 rounded-full shrink-0"
                      style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                    >
                      {session.messages.length}
                    </span>
                    {pendingFlags > 0 && (
                      <span
                        className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full text-[10.5px] font-medium shrink-0"
                        style={{ background: "rgba(217, 119, 6, 0.14)", color: "#b45309" }}
                      >
                        <span className="w-1.5 h-1.5 rounded-full bg-amber-500 dot-pulse" />
                        {pendingFlags} 待核验
                      </span>
                    )}
                  </div>

                  {/* Header Right Controls: Model/Ctx/Stop + Pin + Settings (right of Pin) + Collapse */}
                  <div className="flex items-center gap-1.5 shrink-0" ref={settingsRef}>
                    <div className="hidden sm:flex items-center gap-1.5 mr-1">
                      <ModelSelector compact />
                      <ContextMeter session={session} compact side="bottom" />
                      {isRunning && (
                        <button
                          type="button"
                          onClick={() => void stopSession()}
                          title="强制终止当前任务"
                          aria-label="强制终止"
                          className="h-6 px-2 rounded-full flex items-center gap-1 text-[10.5px] font-medium transition-opacity hover:opacity-90"
                          style={{ background: "#dc2626", color: "#ffffff" }}
                        >
                          <Square className="w-2.5 h-2.5 fill-current" />
                          <span>终止</span>
                        </button>
                      )}
                    </div>

                    <button
                      type="button"
                      onClick={() => setPinned(!pinned)}
                      className="bui-icon-btn w-7 h-7 flex items-center justify-center rounded-lg transition-colors"
                      style={
                        pinned
                          ? { background: "var(--accent-solid)", color: "var(--accent-solid-text)" }
                          : undefined
                      }
                      title={pinned ? "取消固定（移开鼠标自动收起）" : "固定展开状态"}
                      aria-label={pinned ? "取消固定" : "固定展开"}
                    >
                      <Pin className={`w-3.5 h-3.5 transition-transform ${pinned ? "rotate-45" : ""}`} />
                    </button>

                    <div className="relative">
                      <button
                        type="button"
                        onClick={() => setSettingsOpen((v) => !v)}
                        className="bui-icon-btn w-7 h-7 flex items-center justify-center rounded-lg transition-colors"
                        style={
                          settingsOpen
                            ? { background: "var(--bg-active)", color: "var(--text-primary)" }
                            : undefined
                        }
                        title="悬浮窗偏好设置"
                        aria-label="悬浮窗偏好设置"
                      >
                        <Settings2 className="w-3.5 h-3.5" />
                      </button>

                      {/* Settings Popover */}
                      {settingsOpen && (
                        <div
                          className="absolute right-0 top-9 w-60 rounded-xl border p-3 space-y-3 z-50"
                          style={{
                            background: "var(--bg-surface)",
                            borderColor: "var(--border-strong)",
                            boxShadow: "var(--shadow-popover)",
                          }}
                        >
                          <div className="space-y-1.5">
                            <div
                              className="text-[11px] font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              停靠位置
                            </div>
                            <div
                              className="grid grid-cols-2 gap-1 p-0.5 rounded-lg"
                              style={{ background: "var(--bg-subtle)" }}
                            >
                              <button
                                type="button"
                                onClick={() => updatePrefs({ align: "center" })}
                                className="h-7 rounded-md text-[11.5px] font-medium flex items-center justify-center gap-1.5 transition-colors"
                                style={
                                  prefs.align === "center"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                <AlignCenter className="w-3.5 h-3.5" />
                                <span>居中</span>
                              </button>
                              <button
                                type="button"
                                onClick={() => updatePrefs({ align: "right" })}
                                className="h-7 rounded-md text-[11.5px] font-medium flex items-center justify-center gap-1.5 transition-colors"
                                style={
                                  prefs.align === "right"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                <AlignRight className="w-3.5 h-3.5" />
                                <span>靠右</span>
                              </button>
                            </div>
                          </div>

                          <div className="space-y-1.5">
                            <div
                              className="text-[11px] font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              面板宽度
                            </div>
                            <div
                              className="grid grid-cols-2 gap-1 p-0.5 rounded-lg"
                              style={{ background: "var(--bg-subtle)" }}
                            >
                              <button
                                type="button"
                                onClick={() => updatePrefs({ width: "standard" })}
                                className="h-7 rounded-md text-[11.5px] font-medium transition-colors"
                                style={
                                  prefs.width === "standard"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                标准 (620px)
                              </button>
                              <button
                                type="button"
                                onClick={() => updatePrefs({ width: "wide" })}
                                className="h-7 rounded-md text-[11.5px] font-medium transition-colors"
                                style={
                                  prefs.width === "wide"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                宽屏 (780px)
                              </button>
                            </div>
                          </div>

                          <div className="space-y-1.5">
                            <div
                              className="text-[11px] font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              运行中发言
                            </div>
                            <div
                              className="grid grid-cols-2 gap-1 p-0.5 rounded-lg"
                              style={{ background: "var(--bg-subtle)" }}
                            >
                              <button
                                type="button"
                                onClick={() => setInterjectMode("immediate")}
                                className="h-7 rounded-md text-[11.5px] font-medium transition-colors"
                                style={
                                  interjectMode === "immediate"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                直接插嘴
                              </button>
                              <button
                                type="button"
                                onClick={() => setInterjectMode("wait")}
                                className="h-7 rounded-md text-[11.5px] font-medium transition-colors"
                                style={
                                  interjectMode === "wait"
                                    ? {
                                        background: "var(--bg-surface)",
                                        color: "var(--text-primary)",
                                        boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                                      }
                                    : { color: "var(--text-muted)" }
                                }
                              >
                                等待完成
                              </button>
                            </div>
                            <div
                              className="text-[10.5px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {interjectMode === "immediate"
                                ? "运行中可随时注入线索与指令"
                                : "需等待当前对话或任务结束后发送"}
                            </div>
                          </div>

                          <div className="flex items-center justify-between gap-2 pt-0.5">
                            <div className="space-y-0.5">
                              <div
                                className="text-[12px] font-medium"
                                style={{ color: "var(--text-primary)" }}
                              >
                                悬停自动展开
                              </div>
                              <div
                                className="text-[10.5px]"
                                style={{ color: "var(--text-muted)" }}
                              >
                                鼠标移到底部栏时自动向上展开
                              </div>
                            </div>
                            <button
                              type="button"
                              role="switch"
                              aria-checked={prefs.hoverExpand}
                              onClick={() => updatePrefs({ hoverExpand: !prefs.hoverExpand })}
                              className="w-9 h-5 rounded-full p-0.5 transition-colors shrink-0 flex items-center"
                              style={{
                                background: prefs.hoverExpand
                                  ? "var(--accent-solid)"
                                  : "var(--bg-active)",
                              }}
                            >
                              <span
                                className="w-4 h-4 rounded-full bg-white shadow-sm transition-transform"
                                style={{
                                  transform: prefs.hoverExpand
                                    ? "translateX(16px)"
                                    : "translateX(0px)",
                                }}
                              />
                            </button>
                          </div>

                          <div
                            className="pt-2 border-t text-[10.5px]"
                            style={{
                              borderColor: "var(--border-hairline)",
                              color: "var(--text-muted)",
                            }}
                          >
                            配置自动保存在当前浏览器本地
                          </div>
                        </div>
                      )}
                    </div>

                    <button
                      type="button"
                      onClick={handleCollapseImmediate}
                      className="bui-icon-btn w-7 h-7 flex items-center justify-center rounded-lg"
                      title="立即收起"
                      aria-label="收起悬浮对话"
                    >
                      <ChevronDown className="w-4 h-4" />
                    </button>
                  </div>
                </div>

                {/* Message Stream Only */}
                <ThreadView compact hideFlagsBar hideComposer hideUrlBar />
              </div>
            </div>

            {/* Unified Bottom Pill Composer Bar powered by assistant-ui ComposerPrimitive + TriggerPopover */}
            <ComposerPrimitive.TriggerPopoverRoot>
              <ComposerPrimitive.Root
                className="relative p-2 flex flex-col gap-1.5 shrink-0"
                style={{
                  borderTop: isExpanded
                    ? "1px solid var(--border-hairline)"
                    : "1px solid transparent",
                  transition: "border-color 220ms ease",
                }}
              >
                <ComposerAttachmentsStrip className="px-1.5 pt-0.5" />
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => {
                      if (pinned) {
                        handleCollapseImmediate();
                      } else {
                        setPinned(true);
                      }
                    }}
                    className="h-9 px-2.5 rounded-xl flex items-center gap-2 shrink-0 transition-colors hover:opacity-85"
                    style={{
                      background: pinned ? "var(--accent-solid)" : "var(--bg-subtle)",
                      color: pinned ? "var(--accent-solid-text)" : "var(--text-primary)",
                    }}
                    title={pinned ? "点击收起悬浮对话" : "点击固定展开悬浮对话"}
                  >
                    <MessageSquare className="w-4 h-4 shrink-0" />
                    <span className="text-[12px] font-medium hidden sm:inline">对话</span>
                    {pendingFlags > 0 && (
                      <span className="w-2 h-2 rounded-full bg-amber-500 dot-pulse" />
                    )}
                    {isExpanded ? (
                      <ChevronDown className="w-3.5 h-3.5 opacity-70" />
                    ) : (
                      <ChevronUp className="w-3.5 h-3.5 opacity-60" />
                    )}
                  </button>

                  <LexicalComposerInput
                  ref={composerInputRef}
                  autoFocus={false}
                  directiveChip={SlashDirectiveChip}
                  onFocus={() => setInputFocused(true)}
                  onBlur={() => setInputFocused(false)}
                  placeholder={inputPlaceholder}
                  className="flex-1 min-w-0 min-h-9 max-h-24 py-1.5 px-1.5 bg-transparent text-[13px] leading-5"
                />

                {/* Native assistant-ui Slash Command Popover */}
                <ComposerPrimitive.TriggerPopover
                  char="/"
                  adapter={slash.adapter}
                  className="absolute left-3 right-3 bottom-full mb-2 rounded-xl border p-1.5 z-40"
                  style={{
                    background: "var(--bg-surface)",
                    borderColor: "var(--border-strong)",
                    boxShadow: "var(--shadow-popover)",
                  }}
                >
                  <ComposerPrimitive.TriggerPopover.Action {...slash.action} />
                  <ComposerPrimitive.TriggerPopoverItems className="space-y-0.5">
                    {(items) => (
                      <>
                        <div
                          className="px-2 py-1 text-[10.5px] font-medium flex items-center justify-between"
                          style={{ color: "var(--text-muted)" }}
                        >
                          <span>斜杠指令</span>
                          <span className="font-mono text-[10px]">↑↓ 选择 · Enter 确认</span>
                        </div>
                        {items.map((item, index) => {
                          const intentKey = (item.id as SteerIntent) in INTENT_META
                            ? (item.id as SteerIntent)
                            : "hint";
                          const meta = INTENT_META[intentKey];
                          return (
                            <ComposerPrimitive.TriggerPopoverItem
                              key={item.id}
                              item={item}
                              index={index}
                              className="w-full px-2.5 py-2 rounded-lg flex items-center justify-between gap-3 text-left transition-colors data-[highlighted]:bg-[var(--bg-subtle)] hover:bg-[var(--bg-subtle)] outline-none"
                            >
                              <div className="flex items-center gap-2.5 min-w-0">
                                <span
                                  className="w-6 h-6 rounded-md flex items-center justify-center shrink-0"
                                  style={{ background: meta.accentBg, color: meta.accentColor }}
                                >
                                  {renderIntentIcon(intentKey, "w-3.5 h-3.5")}
                                </span>
                                <div className="min-w-0">
                                  <div className="flex items-center gap-2">
                                    <span
                                      className="font-mono text-[12px] font-semibold"
                                      style={{ color: "var(--text-primary)" }}
                                    >
                                      {item.label}
                                    </span>
                                    <span
                                      className="text-[11.5px] font-medium"
                                      style={{ color: meta.accentColor }}
                                    >
                                      {meta.label}
                                    </span>
                                  </div>
                                  {item.description && (
                                    <div
                                      className="text-[11px] truncate"
                                      style={{ color: "var(--text-muted)" }}
                                    >
                                      {item.description}
                                    </div>
                                  )}
                                </div>
                              </div>
                            </ComposerPrimitive.TriggerPopoverItem>
                          );
                        })}
                      </>
                    )}
                  </ComposerPrimitive.TriggerPopoverItems>
                </ComposerPrimitive.TriggerPopover>

                  <ComposerPrimitive.AddAttachment
                    className="bui-icon-btn w-8 h-8 rounded-full flex items-center justify-center shrink-0 transition-colors"
                    style={{ color: "var(--text-secondary)" }}
                    aria-label="上传附件"
                    title="上传题目附件到当前工作区（uploads/）"
                  >
                    <Paperclip className="w-4 h-4" />
                  </ComposerPrimitive.AddAttachment>

                  <ComposerPrimitive.Send
                    className="w-8 h-8 rounded-full flex items-center justify-center shrink-0 transition-opacity hover:opacity-85 disabled:opacity-35"
                    style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                    aria-label="发送消息"
                    title={
                      isRunning && interjectMode === "wait"
                        ? "等待当前任务完成后可发送（可在右上角设置改为「直接插嘴」）"
                        : "发送消息（默认线索 Hint，输入 / 切换指令）"
                    }
                  >
                    <ArrowUp className="w-4 h-4" />
                  </ComposerPrimitive.Send>
                </div>
              </ComposerPrimitive.Root>
            </ComposerPrimitive.TriggerPopoverRoot>
          </div>
        </div>
      </div>
    </div>
  );
}
