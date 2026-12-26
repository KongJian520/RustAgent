import { useState } from "react";
import {
  Activity,
  Clock,
  Cpu,
  FileCheck2,
  GitFork,
  MessageSquare,
  Network,
} from "lucide-react";
import type { WorkbenchSession } from "@ai-harness/workbench-core";
import { getCandidateFlags } from "../types";
import { BlackboardGraph } from "../views/dag/BlackboardGraph";
import { EvidenceAssetLedgerView } from "../views/ledger/EvidenceAssetLedgerView";
import { TimelineGanttView } from "../views/timeline/TimelineGanttView";
import { ParallelBattleTree } from "../views/tree/ParallelBattleTree";
import { FlagReviewBar } from "./flag-review";
import { FloatingChatDock } from "./FloatingChatDock";

export type SolveViewMode = "tree" | "dag" | "timeline" | "ledger";

interface SolveWarRoomViewProps {
  session: WorkbenchSession;
  viewMode: SolveViewMode;
  chatOpen: boolean;
  focusNodeId?: string;
  readOnly?: boolean;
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
  readOnly = false,
  onSetViewMode,
  onSetChatOpen,
  onFocusNodeChange,
  onInspectInDag,
}: SolveWarRoomViewProps) {
  const [collapseSignal, setCollapseSignal] = useState(0);

  const intentNodes = session.board.intentNodes ?? [];
  const activeWorkers = intentNodes.filter((i) => i.status === "claimed");
  const waitingLanes = session.board.lanes.filter((l) => l.status === "waiting");
  const flags = getCandidateFlags(session);
  const pendingFlags = flags.filter((f) => f.status === "pending").length;

  return (
    <div className="flex-1 min-h-0 flex flex-col relative overflow-hidden">
      {/* Top War Room telemetry, view toggle & worker status strip */}
      <div
        className="px-4 py-2 border-b flex items-center justify-between gap-3 shrink-0 flex-wrap"
        style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2 flex-wrap min-w-0">
          {/* Tree / DAG / Timeline / Ledger switcher */}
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
                  ? {
                      background: "var(--bg-surface)",
                      color: "var(--text-primary)",
                      boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                    }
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
                  ? {
                      background: "var(--bg-surface)",
                      color: "var(--text-primary)",
                      boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                    }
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
                  ? {
                      background: "var(--bg-surface)",
                      color: "var(--text-primary)",
                      boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                    }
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
                  ? {
                      background: "var(--bg-surface)",
                      color: "var(--text-primary)",
                      boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                    }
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

        {!readOnly && (
          <button
            type="button"
            onClick={() => {
              if (chatOpen) {
                onSetChatOpen(false);
                setCollapseSignal((n) => n + 1);
              } else {
                onSetChatOpen(true);
              }
            }}
            className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium flex items-center gap-1.5 shrink-0 transition-colors"
            style={{
              background: chatOpen ? "var(--accent-solid)" : "var(--bg-subtle)",
              color: chatOpen ? "var(--accent-solid-text)" : "var(--text-primary)",
              borderColor: chatOpen ? "transparent" : "var(--border-hairline)",
            }}
          >
            <MessageSquare className="w-3.5 h-3.5" />
            <span>{chatOpen ? "取消固定浮窗" : "固定对话浮窗"}</span>
            <span
              className="font-mono text-[10.5px] px-1.5 rounded-full"
              style={{
                background: chatOpen ? "rgba(255,255,255,0.18)" : "var(--bg-active)",
              }}
            >
              {session.messages.length}
            </span>
          </button>
        )}
      </div>

      {/* Main Full-Canvas View (Battle Tree / DAG / Timeline Gantt / Evidence Ledger) */}
      <div className="flex-1 min-h-0 flex flex-col relative">
        {/* Floating compact FlagReviewBar in DAG & Timeline modes (Tree embeds it in Aggregation; Ledger has its own Flags tab) */}
        {!readOnly && (viewMode === "dag" || viewMode === "timeline") && <FlagReviewBar flags={flags} floating />}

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
            readOnly={readOnly}
          />
        )}

        {!readOnly && (
          <FloatingChatDock
            session={session}
            pinned={chatOpen}
            pendingFlags={pendingFlags}
            collapseSignal={collapseSignal}
            onPinnedChange={onSetChatOpen}
          />
        )}
      </div>
    </div>
  );
}
