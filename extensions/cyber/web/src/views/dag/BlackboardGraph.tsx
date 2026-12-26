import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import dagre from "@dagrejs/dagre";
import {
  Background,
  BackgroundVariant,
  Controls,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import {
  BookmarkCheck,
  Check,
  CheckCircle2,
  Compass,
  Copy,
  Flag,
  Lightbulb,
  Loader2,
  Send,
  Sparkles,
  Target,
  Terminal,
  Unlock,
  X,
  XCircle,
} from "lucide-react";
import {
  ToolPayloadViewer,
  useWorkbenchStore,
  type BoardSnapshot,
  type ChatMessageRecord,
  type CompletionNodeItem,
  type FactItem,
  type HintNodeItem,
  type IntentNodeItem,
  type ToolCallItem,
} from "@ai-harness/workbench-core";
import { clearLaneWait } from "../../api";
import type { CandidateFlagItem } from "../../types";

type LayoutDir = "LR" | "TB";

interface OriginNodeData extends Record<string, unknown> {
  kind: "origin";
  dir: LayoutDir;
  title: string;
  goal: string;
  url: string;
}

interface ToolNodeData extends Record<string, unknown> {
  kind: "tool";
  dir: LayoutDir;
  stepIndex: number;
  tool: ToolCallItem;
}

interface FactNodeData extends Record<string, unknown> {
  kind: "fact";
  dir: LayoutDir;
  fact: FactItem;
}

interface IntentNodeData extends Record<string, unknown> {
  kind: "intent";
  dir: LayoutDir;
  intent: IntentNodeItem;
}

interface HintNodeData extends Record<string, unknown> {
  kind: "hint";
  dir: LayoutDir;
  hint: HintNodeItem;
}

interface FlagNodeData extends Record<string, unknown> {
  kind: "flag";
  dir: LayoutDir;
  flag: CandidateFlagItem;
  reportTool?: {
    stepIndex: number;
    tool: ToolCallItem;
  };
}

interface CompletionNodeData extends Record<string, unknown> {
  kind: "completion";
  dir: LayoutDir;
  completion: CompletionNodeItem;
}

type DagNodeData =
  | OriginNodeData
  | ToolNodeData
  | FactNodeData
  | IntentNodeData
  | HintNodeData
  | FlagNodeData
  | CompletionNodeData;

function targetPos(dir: LayoutDir): Position {
  return dir === "TB" ? Position.Top : Position.Left;
}

function sourcePos(dir: LayoutDir): Position {
  return dir === "TB" ? Position.Bottom : Position.Right;
}

function OriginCardNode({ data, selected }: NodeProps<Node<OriginNodeData>>) {
  return (
    <div
      className="w-[268px] rounded-xl border border-l-[3.5px] px-3.5 py-2.5 shadow-sm transition-shadow"
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "var(--accent-solid)" : "var(--border-strong)",
        borderLeftColor: "#c96442",
        boxShadow: selected ? "0 0 0 2px var(--accent-solid)" : "var(--shadow-composer)",
      }}
    >
      <div className="flex items-center gap-1.5 text-[11px] font-semibold mb-1" style={{ color: "var(--accent-warm)" }}>
        <Target className="w-3.5 h-3.5 shrink-0" />
        <span>任务起点 · ORIGIN</span>
      </div>
      <div className="text-[12.5px] font-medium line-clamp-2 leading-snug" style={{ color: "var(--text-primary)" }}>
        {data.goal || data.title}
      </div>
      {data.url && (
        <div
          className="font-mono text-[10.5px] truncate mt-1.5 px-1.5 py-0.5 rounded"
          style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
        >
          {data.url}
        </div>
      )}
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-zinc-400 !border-0" />
    </div>
  );
}

function ToolCardNode({ data, selected }: NodeProps<Node<ToolNodeData>>) {
  const { tool, stepIndex } = data;
  const isFlagTool = tool.name === "report_flag";
  const isRunning = tool.status === "running";
  const isErr = tool.status === "error";

  const accent = isFlagTool ? "#f59e0b" : isErr ? "#ef4444" : isRunning ? "#3b82f6" : "#8b5cf6";

  return (
    <div
      className={`w-[258px] rounded-xl border border-l-[3.5px] px-3 py-2.5 transition-all ${isRunning && !selected ? "dag-node-active" : ""}`}
      style={{
        background: isFlagTool ? "rgba(245, 158, 11, 0.06)" : "var(--bg-surface)",
        borderColor: selected ? accent : isFlagTool ? "rgba(245, 158, 11, 0.5)" : "rgba(139, 92, 246, 0.35)",
        borderLeftColor: accent,
        boxShadow: selected ? `0 0 0 2px ${accent}44` : isRunning ? undefined : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-violet-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 min-w-0">
          {isFlagTool ? (
            <Flag className="w-3.5 h-3.5 shrink-0 text-amber-500" />
          ) : isRunning ? (
            <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin text-blue-500" />
          ) : isErr ? (
            <XCircle className="w-3.5 h-3.5 shrink-0 text-red-500" />
          ) : (
            <Terminal className="w-3.5 h-3.5 shrink-0 text-violet-500" />
          )}
          <span className="font-mono text-[11px] font-semibold truncate" style={{ color: "var(--text-primary)" }}>
            #{stepIndex} {tool.name}
          </span>
        </div>
        <span
          className="text-[9.5px] font-medium px-1.5 py-0.5 rounded-full shrink-0"
          style={
            isRunning
              ? { background: "rgba(59, 130, 246, 0.14)", color: "#2563eb" }
              : isErr
                ? { background: "rgba(239, 68, 68, 0.12)", color: "#dc2626" }
                : { background: "rgba(16, 185, 129, 0.14)", color: "#047857" }
          }
        >
          {isRunning ? "运行中" : isErr ? "失败" : "完成"}
        </span>
      </div>
      <div className="font-mono text-[11px] leading-snug line-clamp-2" style={{ color: "var(--text-secondary)" }}>
        {tool.summary || tool.name}
      </div>
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-violet-500 !border-0" />
    </div>
  );
}

function FactCardNode({ data, selected }: NodeProps<Node<FactNodeData>>) {
  const { fact } = data;
  const retired = fact.status === "retired";
  const evidenceCount = fact.evidence?.length ?? 0;

  return (
    <div
      className={`w-[282px] rounded-xl border border-l-[3.5px] px-3.5 py-2.5 transition-all ${retired ? "opacity-55" : ""}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: selected
          ? "#10b981"
          : retired
            ? "var(--border-hairline)"
            : "rgba(16, 185, 129, 0.4)",
        borderLeftColor: retired ? "#71717a" : "#10b981",
        boxShadow: selected ? "0 0 0 2px rgba(16, 185, 129, 0.35)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-emerald-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 min-w-0">
          <BookmarkCheck className="w-3.5 h-3.5 shrink-0" style={{ color: retired ? "var(--text-muted)" : "#10b981" }} />
          <span className="font-mono text-[11.5px] font-semibold" style={{ color: "var(--text-primary)" }}>
            {fact.key}
          </span>
          {retired && (
            <span
              className="text-[9.5px] px-1.5 py-0.5 rounded font-medium"
              style={{ background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }}
            >
              已作废
            </span>
          )}
        </div>
        <span className="font-mono text-[10px] truncate" style={{ color: "var(--text-muted)" }}>
          {fact.source}
        </span>
      </div>
      <div
        className={`text-[12px] leading-relaxed line-clamp-3 ${retired ? "line-through" : ""}`}
        style={{ color: "var(--text-primary)" }}
      >
        {fact.val}
      </div>
      <div className="mt-2 flex items-center justify-between gap-1.5 flex-wrap">
        <div className="flex items-center gap-1 flex-wrap">
          {(fact.tags ?? []).slice(0, 3).map((tag) => (
            <span
              key={tag}
              className="font-mono text-[9.5px] px-1.5 py-0.5 rounded"
              style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
            >
              #{tag}
            </span>
          ))}
        </div>
        <span
          className="font-mono text-[10px] px-1.5 py-0.5 rounded"
          style={{
            background: evidenceCount > 0 ? "rgba(16, 185, 129, 0.12)" : "var(--bg-subtle)",
            color: evidenceCount > 0 ? "#047857" : "var(--text-muted)",
          }}
        >
          {evidenceCount} 条证据
        </span>
      </div>
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-emerald-500 !border-0" />
    </div>
  );
}

function IntentCardNode({ data, selected }: NodeProps<Node<IntentNodeData>>) {
  const { intent } = data;
  const isClaimed = intent.status === "claimed";
  const isConcluded = intent.status === "concluded";
  const isAbandoned = intent.status === "abandoned";
  const isWaiting = Boolean(intent.waitingOn);

  const accent = isWaiting
    ? "#d97706"
    : isClaimed
      ? "#3b82f6"
      : isConcluded
        ? "#10b981"
        : isAbandoned
          ? "#71717a"
          : "#6366f1";

  return (
    <div
      className={`w-[272px] rounded-xl border border-l-[3.5px] px-3.5 py-2.5 transition-all ${isAbandoned ? "opacity-55" : ""} ${isClaimed && !selected ? "dag-node-active" : ""}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "#3b82f6" : `${accent}55`,
        borderLeftColor: accent,
        boxShadow: selected ? "0 0 0 2px rgba(59, 130, 246, 0.3)" : isClaimed ? undefined : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-blue-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 min-w-0">
          {isClaimed ? (
            <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin text-blue-500" />
          ) : isConcluded ? (
            <CheckCircle2 className="w-3.5 h-3.5 shrink-0 text-emerald-500" />
          ) : isAbandoned ? (
            <XCircle className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
          ) : (
            <Compass className="w-3.5 h-3.5 shrink-0 text-blue-500" />
          )}
          <span className="font-mono text-[11.5px] font-semibold" style={{ color: "var(--text-primary)" }}>
            {intent.id}
          </span>
          {intent.lane && (
            <span
              className="font-mono text-[9.5px] px-1.5 py-0.5 rounded truncate max-w-[90px]"
              style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
            >
              {intent.lane}
            </span>
          )}
        </div>
        <span
          className="text-[10px] font-medium px-1.5 py-0.5 rounded-full shrink-0"
          style={
            isClaimed
              ? { background: "rgba(59, 130, 246, 0.14)", color: "#2563eb" }
              : isConcluded
                ? { background: "rgba(16, 185, 129, 0.14)", color: "#047857" }
                : isAbandoned
                  ? { background: "var(--bg-subtle)", color: "var(--text-muted)" }
                  : { background: "var(--bg-subtle)", color: "var(--text-secondary)" }
          }
        >
          {isClaimed ? "执行中" : isConcluded ? "已完成" : isAbandoned ? "已放弃" : "待认领"}
        </span>
      </div>
      <div className="text-[12px] leading-relaxed line-clamp-3" style={{ color: "var(--text-primary)" }}>
        {intent.description}
      </div>
      {(intent.worker || intent.waitingOn) && (
        <div className="mt-2 flex items-center gap-1.5 flex-wrap">
          {intent.worker && (
            <span
              className="font-mono text-[10px] px-1.5 py-0.5 rounded"
              style={{ background: "rgba(59, 130, 246, 0.1)", color: "#2563eb" }}
            >
              worker: {intent.worker}
            </span>
          )}
          {intent.waitingOn && (
            <span
              className="font-mono text-[10px] px-1.5 py-0.5 rounded truncate max-w-[160px]"
              style={{ background: "rgba(217, 119, 6, 0.14)", color: "#b45309" }}
            >
              wait: {intent.waitingOn}
            </span>
          )}
        </div>
      )}
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-blue-500 !border-0" />
    </div>
  );
}

function FlagCardNode({ data, selected }: NodeProps<Node<FlagNodeData>>) {
  const { flag, reportTool } = data;
  const isVerified = flag.status === "verified";
  const isRejected = flag.status === "rejected";
  const accent = isVerified ? "#10b981" : isRejected ? "#ef4444" : "#f59e0b";

  return (
    <div
      className="w-[292px] rounded-xl border border-l-[4px] px-3.5 py-2.5 shadow-sm transition-all"
      style={{
        background: isVerified
          ? "rgba(16, 185, 129, 0.08)"
          : isRejected
            ? "rgba(239, 68, 68, 0.06)"
            : "rgba(245, 158, 11, 0.09)",
        borderColor: selected ? accent : `${accent}77`,
        borderLeftColor: accent,
        boxShadow: selected ? `0 0 0 2px ${accent}44` : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-amber-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1.5">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold shrink-0 whitespace-nowrap" style={{ color: accent }}>
          <Flag className="w-3.5 h-3.5 shrink-0" />
          <span>{reportTool ? `#${reportTool.stepIndex} report_flag` : "FLAG 汇报"}</span>
        </div>
        <span
          className="text-[10px] font-medium px-2 py-0.5 rounded-full shrink-0 whitespace-nowrap"
          style={
            isVerified
              ? { background: "rgba(16, 185, 129, 0.18)", color: "#047857" }
              : isRejected
                ? { background: "rgba(239, 68, 68, 0.16)", color: "#dc2626" }
                : { background: "rgba(245, 158, 11, 0.2)", color: "#b45309" }
          }
        >
          {isVerified ? "已确认正确" : isRejected ? "已打回" : "待人工核验"}
        </span>
      </div>
      <div
        className="font-mono text-[12px] font-semibold break-all px-2 py-1.5 rounded-lg border"
        style={{
          background: "var(--bg-surface)",
          borderColor: `${accent}44`,
          color: "var(--text-primary)",
        }}
      >
        {flag.value}
      </div>
      <div className="mt-1.5 flex items-center justify-between gap-2 text-[10px] font-mono" style={{ color: "var(--text-muted)" }}>
        <span className="truncate">来源：{flag.source}</span>
      </div>
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-amber-500 !border-0" />
    </div>
  );
}

function HintCardNode({ data, selected }: NodeProps<Node<HintNodeData>>) {
  return (
    <div
      className="w-[244px] rounded-xl border border-l-[3.5px] px-3 py-2 shadow-sm"
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "var(--accent-warm)" : "rgba(201, 100, 66, 0.42)",
        borderLeftColor: "#c96442",
        boxShadow: selected ? "0 0 0 2px rgba(201, 100, 66, 0.3)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-amber-500 !border-0" />
      <div className="flex items-center justify-between gap-1.5 mb-1">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold" style={{ color: "var(--accent-warm)" }}>
          <Lightbulb className="w-3.5 h-3.5 shrink-0" />
          <span>Hint · {data.hint.id}</span>
        </div>
        <span className="font-mono text-[10px]" style={{ color: "var(--text-muted)" }}>
          {data.hint.creator}
        </span>
      </div>
      <div className="text-[11.5px] leading-relaxed line-clamp-3" style={{ color: "var(--text-primary)" }}>
        {data.hint.content}
      </div>
      <Handle type="source" position={sourcePos(data.dir)} className="!w-2 !h-2 !bg-amber-500 !border-0" />
    </div>
  );
}

function CompletionCardNode({ data, selected }: NodeProps<Node<CompletionNodeData>>) {
  return (
    <div
      className="w-[296px] rounded-xl border border-l-[4px] px-3.5 py-3 shadow-sm"
      style={{
        background: "rgba(16, 185, 129, 0.06)",
        borderColor: selected ? "#10b981" : "rgba(16, 185, 129, 0.55)",
        borderLeftColor: "#10b981",
        boxShadow: selected ? "0 0 0 2px rgba(16, 185, 129, 0.35)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={targetPos(data.dir)} className="!w-2 !h-2 !bg-emerald-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 text-[11.5px] font-semibold text-emerald-600 shrink-0 whitespace-nowrap">
          <Sparkles className="w-3.5 h-3.5 shrink-0" />
          <span>Completion · 任务达成</span>
        </div>
        <span
          className="font-mono text-[10px] truncate min-w-0"
          style={{ color: "var(--text-muted)" }}
          title={`by ${data.completion.by}`}
        >
          by {data.completion.by}
        </span>
      </div>
      <div className="text-[12px] leading-relaxed line-clamp-4" style={{ color: "var(--text-primary)" }}>
        {data.completion.description}
      </div>
    </div>
  );
}

type EdgeState = "active" | "completed" | "pending" | "error";

const EDGE_LABEL_STYLE = {
  light: {
    active: { fontSize: 10, fontWeight: 600, fill: "#2563eb" },
    completed: { fontSize: 10, fontWeight: 500, fill: "#047857" },
    pending: { fontSize: 10, fontWeight: 500, fill: "#52525b" },
    error: { fontSize: 10, fontWeight: 600, fill: "#dc2626" },
  },
  dark: {
    active: { fontSize: 10, fontWeight: 600, fill: "#60a5fa" },
    completed: { fontSize: 10, fontWeight: 500, fill: "#34d399" },
    pending: { fontSize: 10, fontWeight: 500, fill: "#a1a1aa" },
    error: { fontSize: 10, fontWeight: 600, fill: "#f87171" },
  },
} as const;

const EDGE_LABEL_BG_STYLE = {
  light: {
    active: { fill: "#eff6ff", fillOpacity: 0.96, stroke: "#93c5fd", strokeWidth: 0.8 },
    completed: { fill: "#ecfdf5", fillOpacity: 0.94, stroke: "#a7f3d0", strokeWidth: 0.8 },
    pending: { fill: "#ffffff", fillOpacity: 0.9 },
    error: { fill: "#fef2f2", fillOpacity: 0.96, stroke: "#fca5a5", strokeWidth: 0.8 },
  },
  dark: {
    active: { fill: "#172554", fillOpacity: 0.92, stroke: "#3b82f6", strokeWidth: 0.8 },
    completed: { fill: "#064e3b", fillOpacity: 0.9, stroke: "#10b981", strokeWidth: 0.8 },
    pending: { fill: "#18181b", fillOpacity: 0.9 },
    error: { fill: "#450a0a", fillOpacity: 0.92, stroke: "#ef4444", strokeWidth: 0.8 },
  },
} as const;

const EDGE_LABEL_BG_PADDING: [number, number] = [5, 2];

const NODE_TYPES = {
  originNode: OriginCardNode,
  toolNode: ToolCardNode,
  factNode: FactCardNode,
  intentNode: IntentCardNode,
  flagNode: FlagCardNode,
  hintNode: HintCardNode,
  completionNode: CompletionCardNode,
};

function nodeDimensions(type?: string): { width: number; height: number } {
  switch (type) {
    case "completionNode":
      return { width: 300, height: 132 };
    case "flagNode":
      return { width: 296, height: 118 };
    case "factNode":
      return { width: 286, height: 128 };
    case "toolNode":
      return { width: 262, height: 92 };
    case "hintNode":
      return { width: 248, height: 96 };
    default:
      return { width: 276, height: 120 };
  }
}

function layoutDag(nodes: Node<DagNodeData>[], edges: Edge[], direction: LayoutDir): Node<DagNodeData>[] {
  const g = new dagre.graphlib.Graph();
  g.setDefaultEdgeLabel(() => ({}));
  g.setGraph({
    rankdir: direction,
    nodesep: direction === "LR" ? 36 : 44,
    ranksep: direction === "LR" ? 86 : 70,
    marginx: 32,
    marginy: 32,
  });

  for (const node of nodes) {
    const dim = nodeDimensions(node.type);
    g.setNode(node.id, dim);
  }
  for (const edge of edges) {
    g.setEdge(edge.source, edge.target);
  }

  dagre.layout(g);

  return nodes.map((node) => {
    const pos = g.node(node.id);
    const dim = nodeDimensions(node.type);
    return {
      ...node,
      position: {
        x: (pos?.x ?? 0) - dim.width / 2,
        y: (pos?.y ?? 0) - dim.height / 2,
      },
    };
  });
}

interface BlackboardGraphProps {
  board: BoardSnapshot;
  sessionTitle: string;
  sessionUrl: string;
  messages?: ChatMessageRecord[];
  candidateFlags?: CandidateFlagItem[];
  focusNodeId?: string;
  onFocusNodeChange?: (nodeId?: string) => void;
  readOnly?: boolean;
}

export function BlackboardGraph({
  board,
  sessionTitle,
  sessionUrl,
  messages = [],
  candidateFlags = [],
  focusNodeId,
  onFocusNodeChange,
  readOnly = false,
}: BlackboardGraphProps) {
  const { sendSteering, theme } = useWorkbenchStore();
  const [direction, setDirection] = useState<LayoutDir>("LR");
  const [selectedId, setSelectedId] = useState<string | undefined>(focusNodeId);
  const [dispatchText, setDispatchText] = useState("");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    if (focusNodeId !== undefined) {
      setSelectedId(focusNodeId);
    }
  }, [focusNodeId]);

  // Only extract fallback tool trace when no intentNodes exist, and stabilize by tool signature
  // so streaming text/reasoning deltas in `messages` never trigger DAG re-layout or edge flicker.
  const hasIntents = (board.intentNodes?.length ?? 0) > 0;
  const fallbackToolsCacheRef = useRef<{ sig: string; totalCount: number; items: ToolCallItem[] }>({
    sig: "",
    totalCount: 0,
    items: [],
  });
  const fallbackTools = useMemo(() => {
    if (hasIntents) {
      if (fallbackToolsCacheRef.current.sig !== "") {
        fallbackToolsCacheRef.current = { sig: "", totalCount: 0, items: [] };
      }
      return fallbackToolsCacheRef.current;
    }
    const allTools: ToolCallItem[] = [];
    for (const m of messages) {
      if (m.tools && m.tools.length > 0) {
        allTools.push(...m.tools);
      }
    }
    const visibleTools = allTools.slice(-10);
    const sig = visibleTools
      .map((t) => `${t.id}:${t.status}:${t.name}:${t.summary ?? ""}:${t.output?.length ?? 0}`)
      .join("|");
    if (sig === fallbackToolsCacheRef.current.sig && allTools.length === fallbackToolsCacheRef.current.totalCount) {
      return fallbackToolsCacheRef.current;
    }
    const next = { sig, totalCount: allTools.length, items: visibleTools };
    fallbackToolsCacheRef.current = next;
    return next;
  }, [hasIntents, messages]);

  const { baseNodes, edges } = useMemo(() => {
    const rawNodes: Node<DagNodeData>[] = [];
    const rawEdges: Edge[] = [];
    const edgeSet = new Set<string>();
    const themeKey = theme === "dark" ? "dark" : "light";

    const addEdge = (
      source: string,
      target: string,
      opts?: { state?: EdgeState; dashed?: boolean; color?: string; label?: string },
    ) => {
      const id = `${source}->${target}`;
      if (edgeSet.has(id)) return;
      edgeSet.add(id);
      const state: EdgeState = opts?.state ?? "pending";
      const strokeColor = opts?.color ?? (theme === "dark" ? "#52525b" : "#a1a1aa");
      rawEdges.push({
        id,
        source,
        target,
        type: "smoothstep",
        animated: false,
        className:
          state === "active"
            ? "dag-edge-active"
            : state === "completed" || state === "error"
              ? "dag-edge-completed"
              : "dag-edge-pending",
        zIndex: state === "active" ? 10 : state === "error" ? 5 : state === "completed" ? 2 : 1,
        label: opts?.label,
        labelStyle: EDGE_LABEL_STYLE[themeKey][state],
        labelBgStyle: EDGE_LABEL_BG_STYLE[themeKey][state],
        labelBgPadding: EDGE_LABEL_BG_PADDING,
        labelBgBorderRadius: 4,
        style: {
          stroke: strokeColor,
          strokeWidth: state === "active" ? 2.2 : state === "completed" || state === "error" ? 1.8 : 1.5,
          strokeDasharray: state === "active" ? undefined : opts?.dashed ? "5 4" : undefined,
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          width: 14,
          height: 14,
          color: strokeColor,
        },
      });
    };

    const originId = "origin";
    rawNodes.push({
      id: originId,
      type: "originNode",
      position: { x: 0, y: 0 },
      data: {
        kind: "origin",
        dir: direction,
        title: sessionTitle,
        goal: board.goal || board.origin || sessionTitle,
        url: sessionUrl,
      },
    });

    const intentNodes = board.intentNodes ?? [];
    const intentIds = new Set(intentNodes.map((i) => i.id));
    const factIds = new Set(board.facts.map((f) => f.key));

    const extractReportedFlagValue = (tool: ToolCallItem): string | null => {
      if (tool.name !== "report_flag") return null;
      if (tool.argsJson) {
        try {
          const parsed = JSON.parse(tool.argsJson) as { flag?: unknown };
          if (typeof parsed.flag === "string" && parsed.flag.trim()) {
            return parsed.flag.trim();
          }
        } catch {
          // ignore JSON parse errors and fall back to summary
        }
      }
      const trimmed = tool.summary?.trim();
      return trimmed || null;
    };

    const flagByValue = new Map<string, CandidateFlagItem>();
    for (const flag of candidateFlags) {
      if (!flagByValue.has(flag.value)) {
        flagByValue.set(flag.value, flag);
      }
    }
    const flagNodeIds: string[] = [];
    const emittedFlagIds = new Set<string>();

    // When no multi-intent DAG exists yet (e.g. 1-shot Bootstrap), surface real tool calls
    // as sequential execution nodes so the DAG visualizes the actual attack/recon trace.
    // Merge `report_flag` calls with their corresponding candidateFlag into a single Flag node.
    const toolNodeIds = new Set<string>();
    let lastToolNodeId: string | null = null;
    if (intentNodes.length === 0) {
      const visibleTools = fallbackTools.items;
      let prevId = originId;
      visibleTools.forEach((tool, idx) => {
        const stepIndex = fallbackTools.totalCount - visibleTools.length + idx + 1;
        const reportedValue = extractReportedFlagValue(tool);
        const matchedFlag = reportedValue ? flagByValue.get(reportedValue) : undefined;

        if (matchedFlag) {
          const fid = `flag:${matchedFlag.id}`;
          if (!emittedFlagIds.has(matchedFlag.id)) {
            emittedFlagIds.add(matchedFlag.id);
            flagNodeIds.push(fid);
            rawNodes.push({
              id: fid,
              type: "flagNode",
              position: { x: 0, y: 0 },
              data: {
                kind: "flag",
                dir: direction,
                flag: matchedFlag,
                reportTool: { stepIndex, tool },
              },
            });
          }
          if (prevId !== fid) {
            const flagState: EdgeState =
              matchedFlag.status === "verified"
                ? "completed"
                : matchedFlag.status === "rejected"
                  ? "error"
                  : "active";
            addEdge(prevId, fid, {
              state: flagState,
              color:
                matchedFlag.status === "verified"
                  ? "#10b981"
                  : matchedFlag.status === "rejected"
                    ? "#ef4444"
                    : "#f59e0b",
              label: "上报 Flag",
            });
          }
          prevId = fid;
          lastToolNodeId = fid;
          return;
        }

        const tid = `tool:${tool.id}`;
        toolNodeIds.add(tid);
        rawNodes.push({
          id: tid,
          type: "toolNode",
          position: { x: 0, y: 0 },
          data: {
            kind: "tool",
            dir: direction,
            stepIndex,
            tool,
          },
        });
        const toolState: EdgeState =
          tool.status === "running" ? "active" : tool.status === "error" ? "error" : "completed";
        addEdge(prevId, tid, {
          state: toolState,
          color:
            tool.status === "running"
              ? "#3b82f6"
              : tool.status === "error"
                ? "#ef4444"
                : tool.name === "report_flag"
                  ? "#f59e0b"
                  : "#8b5cf6",
          label: idx === 0 ? "侦察" : tool.name === "report_flag" ? "上报" : undefined,
        });
        prevId = tid;
        lastToolNodeId = tid;
      });
    }

    for (const fact of board.facts) {
      // Skip redundant f1 origin echo if tool trace is already shown directly from Origin
      if (fact.key === "f1" && intentNodes.length === 0 && lastToolNodeId && (fact.evidence?.length ?? 0) === 0) {
        factIds.delete("f1");
        continue;
      }
      rawNodes.push({
        id: fact.key,
        type: "factNode",
        position: { x: 0, y: 0 },
        data: { kind: "fact", dir: direction, fact },
      });

      let connected = false;
      if (fact.fromIntent && intentIds.has(fact.fromIntent)) {
        addEdge(fact.fromIntent, fact.key, { state: "completed", color: "#10b981", label: "产出" });
        connected = true;
      }
      for (const upFact of fact.fromFacts ?? []) {
        if (factIds.has(upFact) && upFact !== fact.key) {
          addEdge(upFact, fact.key, { state: "completed", color: "#10b981" });
          connected = true;
        }
      }
      if (!connected) {
        addEdge(lastToolNodeId ?? originId, fact.key, { state: "completed", color: "#10b981", label: "发现" });
      }
    }

    for (const intent of intentNodes) {
      rawNodes.push({
        id: intent.id,
        type: "intentNode",
        position: { x: 0, y: 0 },
        data: { kind: "intent", dir: direction, intent },
      });

      const isClaimed = intent.status === "claimed";
      const isConcluded = intent.status === "concluded";
      const intentEdgeState: EdgeState = isClaimed ? "active" : isConcluded ? "completed" : "pending";
      const primaryColor = isClaimed ? "#3b82f6" : isConcluded ? "#10b981" : "#6366f1";
      const depColor = isClaimed ? "#3b82f6" : isConcluded ? "#10b981" : "#71717a";

      let connected = false;
      for (const srcFact of intent.from) {
        if (factIds.has(srcFact)) {
          addEdge(srcFact, intent.id, {
            state: intentEdgeState,
            color: primaryColor,
            label: "衍生",
          });
          connected = true;
        }
      }
      for (const prevIntent of intent.after) {
        if (intentIds.has(prevIntent) && prevIntent !== intent.id) {
          addEdge(prevIntent, intent.id, {
            state: intentEdgeState,
            dashed: !isConcluded,
            color: depColor,
            label: "依赖",
          });
          connected = true;
        }
      }
      if (!connected) {
        addEdge(originId, intent.id, {
          state: intentEdgeState,
          color: primaryColor,
          label: "拆解",
        });
      }

      if (intent.conclusionFact && factIds.has(intent.conclusionFact)) {
        addEdge(intent.id, intent.conclusionFact, { state: "completed", color: "#10b981", label: "产出" });
      }
    }

    for (const hint of board.hints ?? []) {
      const hintNodeId = `hint:${hint.id}`;
      rawNodes.push({
        id: hintNodeId,
        type: "hintNode",
        position: { x: 0, y: 0 },
        data: { kind: "hint", dir: direction, hint },
      });
      addEdge(originId, hintNodeId, { state: "pending", dashed: true, color: "#c96442", label: "线索" });
    }

    for (const flag of candidateFlags) {
      if (emittedFlagIds.has(flag.id)) continue;
      const fid = `flag:${flag.id}`;
      emittedFlagIds.add(flag.id);
      flagNodeIds.push(fid);
      rawNodes.push({
        id: fid,
        type: "flagNode",
        position: { x: 0, y: 0 },
        data: { kind: "flag", dir: direction, flag },
      });

      const factRef = flag.source.startsWith("fact:") ? flag.source.slice(5) : null;
      const toolRef = flag.source.startsWith("tool:") ? `tool:${flag.source.slice(5)}` : null;
      const sourceNodeId =
        (factRef && factIds.has(factRef) && factRef) ||
        (toolRef && toolNodeIds.has(toolRef) && toolRef) ||
        lastToolNodeId ||
        Array.from(factIds).pop() ||
        originId;

      addEdge(sourceNodeId, fid, {
        state: flag.status === "verified" ? "completed" : flag.status === "rejected" ? "error" : "active",
        color: flag.status === "verified" ? "#10b981" : flag.status === "rejected" ? "#ef4444" : "#f59e0b",
        label: "上报 Flag",
      });
    }

    if (board.completion) {
      const compId = "completion";
      rawNodes.push({
        id: compId,
        type: "completionNode",
        position: { x: 0, y: 0 },
        data: { kind: "completion", dir: direction, completion: board.completion },
      });
      let linked = false;
      for (const fid of flagNodeIds) {
        addEdge(fid, compId, { state: "completed", color: "#10b981", label: "收敛" });
        linked = true;
      }
      for (const srcFact of board.completion.from) {
        if (factIds.has(srcFact)) {
          addEdge(srcFact, compId, { state: "completed", color: "#10b981", label: "收敛" });
          linked = true;
        }
      }
      if (!linked) {
        addEdge(lastToolNodeId ?? originId, compId, { state: "completed", color: "#10b981", label: "收敛" });
      }
    }

    const laidOut = layoutDag(rawNodes, rawEdges, direction);
    return { baseNodes: laidOut, edges: rawEdges };
  }, [board, sessionTitle, sessionUrl, fallbackTools, candidateFlags, direction, theme]);

  const nodes = useMemo(
    () => baseNodes.map((n) => (n.id === selectedId ? { ...n, selected: true } : n)),
    [baseNodes, selectedId],
  );

  const selectedNode = useMemo(
    () => nodes.find((n) => n.id === selectedId),
    [nodes, selectedId],
  );

  const handleSelect = useCallback(
    (nodeId?: string) => {
      setSelectedId(nodeId);
      onFocusNodeChange?.(nodeId);
    },
    [onFocusNodeChange],
  );

  const handleCopy = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey(null), 1300);
    } catch {
      // Ignore clipboard errors
    }
  };

  const handleDispatchFromNode = async () => {
    const trimmed = dispatchText.trim();
    if (!trimmed || !selectedNode) return;
    await sendSteering(`针对黑板节点 [${selectedNode.id}]：${trimmed}`, "dispatch");
    setDispatchText("");
  };

  return (
    <div className="relative flex-1 min-h-0 w-full h-full">
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={NODE_TYPES}
        onNodeClick={(_, node) => handleSelect(node.id)}
        onPaneClick={() => handleSelect(undefined)}
        fitView
        fitViewOptions={{ padding: 0.24, maxZoom: 1.05 }}
        minZoom={0.25}
        maxZoom={1.75}
        proOptions={{ hideAttribution: true }}
      >
        <Background
          variant={BackgroundVariant.Dots}
          gap={20}
          size={1.2}
          color={theme === "dark" ? "rgba(255,255,255,0.12)" : "rgba(24,24,27,0.12)"}
        />
        <Controls position="bottom-left" showInteractive={false} />
        <MiniMap
          position="bottom-right"
          pannable
          zoomable
          nodeColor={(n) => {
            if (n.type === "factNode") return "#10b981";
            if (n.type === "intentNode") return "#3b82f6";
            if (n.type === "toolNode") return "#8b5cf6";
            if (n.type === "flagNode") return "#f59e0b";
            if (n.type === "hintNode") return "#c96442";
            if (n.type === "completionNode") return "#059669";
            return "#71717a";
          }}
          maskColor={theme === "dark" ? "rgba(0,0,0,0.45)" : "rgba(24,24,27,0.08)"}
        />
      </ReactFlow>

      {/* Top-right layout toggle + compact legend */}
      <div className="absolute top-3 right-3 z-10 flex items-center gap-2 flex-wrap justify-end">
        <div
          className="hidden sm:flex items-center gap-2.5 px-2.5 py-1.5 rounded-lg border text-[10.5px] shadow-sm"
          style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)", color: "var(--text-secondary)" }}
        >
          <span className="inline-flex items-center gap-1"><span className="w-2 h-2 rounded-full bg-[#c96442]" />起点</span>
          <span className="inline-flex items-center gap-1"><span className="w-2 h-2 rounded-full bg-violet-500" />工具步骤</span>
          <span className="inline-flex items-center gap-1"><span className="w-2 h-2 rounded-full bg-blue-500" />探索意图</span>
          <span className="inline-flex items-center gap-1"><span className="w-2 h-2 rounded-full bg-emerald-500" />已验证事实</span>
          <span className="inline-flex items-center gap-1"><span className="w-2 h-2 rounded-full bg-amber-500" />Flag</span>
        </div>

        <div
          className="inline-flex p-0.5 rounded-lg border text-[11px] font-medium shadow-sm"
          style={{ background: "var(--bg-surface)", borderColor: "var(--border-strong)" }}
        >
          <button
            type="button"
            onClick={() => setDirection("LR")}
            className="px-2 py-1 rounded-md transition-colors"
            style={
              direction === "LR"
                ? { background: "var(--bg-active)", color: "var(--text-primary)" }
                : { color: "var(--text-muted)" }
            }
          >
            横向 DAG
          </button>
          <button
            type="button"
            onClick={() => setDirection("TB")}
            className="px-2 py-1 rounded-md transition-colors"
            style={
              direction === "TB"
                ? { background: "var(--bg-active)", color: "var(--text-primary)" }
                : { color: "var(--text-muted)" }
            }
          >
            纵向 DAG
          </button>
        </div>
      </div>

      {/* Selected node floating inspector card */}
      {selectedNode && (
        <div
          className="absolute top-3 left-3 z-20 w-[350px] max-w-[calc(100%-24px)] max-h-[calc(100%-96px)] flex flex-col rounded-2xl border overflow-hidden"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            boxShadow: "var(--shadow-popover)",
          }}
        >
          <div
            className="px-3.5 py-2.5 border-b flex items-center justify-between gap-2 shrink-0"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <div className="flex items-center gap-2 min-w-0">
              <span className="font-mono text-[12px] font-semibold truncate" style={{ color: "var(--text-primary)" }}>
                {selectedNode.id}
              </span>
              <span
                className="text-[10.5px] px-1.5 py-0.5 rounded font-medium"
                style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
              >
                {selectedNode.data.kind}
              </span>
            </div>
            <button
              type="button"
              onClick={() => handleSelect(undefined)}
              className="bui-icon-btn w-6 h-6 flex items-center justify-center"
              aria-label="关闭节点详情"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>

          <div className="flex-1 overflow-y-auto thin-scroll p-3.5 space-y-3 text-[12.5px]">
            {selectedNode.data.kind === "origin" && (
              <>
                <div className="leading-relaxed whitespace-pre-wrap">{selectedNode.data.goal}</div>
                {selectedNode.data.url && (
                  <div
                    className="font-mono text-[11px] px-2.5 py-1.5 rounded-lg break-all"
                    style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                  >
                    {selectedNode.data.url}
                  </div>
                )}
              </>
            )}

            {selectedNode.data.kind === "tool" && (
              <>
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-[12px] font-semibold text-violet-600">
                    {selectedNode.data.tool.name}
                  </span>
                  <span className="font-mono text-[10.5px]" style={{ color: "var(--text-muted)" }}>
                    {selectedNode.data.tool.status}
                  </span>
                </div>
                <ToolPayloadViewer
                  toolName={selectedNode.data.tool.name}
                  argsJson={selectedNode.data.tool.argsJson}
                  output={selectedNode.data.tool.output}
                  artifactPath={selectedNode.data.tool.artifactPath}
                  outputLabel="返回输出"
                />
              </>
            )}

            {selectedNode.data.kind === "flag" && (
              <>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                    Flag 精确值
                  </span>
                  <button
                    type="button"
                    onClick={() => void handleCopy("flag-val", selectedNode.data.kind === "flag" ? selectedNode.data.flag.value : "")}
                    className="bui-icon-btn px-1.5 py-0.5 text-[10.5px] flex items-center gap-1"
                  >
                    {copiedKey === "flag-val" ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                    <span>{copiedKey === "flag-val" ? "已复制" : "复制"}</span>
                  </button>
                </div>
                <div
                  className="font-mono text-[12.5px] font-semibold break-all p-2.5 rounded-lg border"
                  style={{ background: "var(--bg-canvas)", borderColor: "rgba(245, 158, 11, 0.45)" }}
                >
                  {selectedNode.data.flag.value}
                </div>
                <div className="flex flex-wrap gap-1.5 text-[11px] font-mono">
                  <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                    status: {selectedNode.data.flag.status}
                  </span>
                  <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                    source: {selectedNode.data.flag.source}
                  </span>
                </div>
                {selectedNode.data.flag.note && (
                  <pre
                    className="font-mono text-[11px] whitespace-pre-wrap break-all leading-relaxed p-2 rounded-lg border max-h-40 overflow-y-auto thin-scroll"
                    style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
                  >
                    {selectedNode.data.flag.note}
                  </pre>
                )}
                {selectedNode.data.reportTool && (
                  <ToolPayloadViewer
                    toolName={selectedNode.data.reportTool.tool.name}
                    argsJson={selectedNode.data.reportTool.tool.argsJson}
                    output={selectedNode.data.reportTool.tool.output}
                    artifactPath={selectedNode.data.reportTool.tool.artifactPath}
                    argsLabel={`#${selectedNode.data.reportTool.stepIndex} report_flag 调用参数`}
                    outputLabel="report_flag 返回输出"
                  />
                )}
              </>
            )}

            {selectedNode.data.kind === "fact" && (
              <>
                <div className="leading-relaxed whitespace-pre-wrap">{selectedNode.data.fact.val}</div>
                <div className="flex flex-wrap gap-1.5 text-[11px] font-mono">
                  <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                    creator: {selectedNode.data.fact.source}
                  </span>
                  {selectedNode.data.fact.fromIntent && (
                    <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                      from_intent: {selectedNode.data.fact.fromIntent}
                    </span>
                  )}
                </div>
                {selectedNode.data.fact.retiredReason && (
                  <div
                    className="px-2.5 py-1.5 rounded-lg text-[11.5px]"
                    style={{ background: "rgba(220, 38, 38, 0.08)", color: "#dc2626" }}
                  >
                    作废原因：{selectedNode.data.fact.retiredReason}
                  </div>
                )}
                {(selectedNode.data.fact.evidence?.length ?? 0) > 0 && (
                  <div className="space-y-1.5">
                    <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                      证据链 ({selectedNode.data.fact.evidence?.length})
                    </div>
                    {selectedNode.data.fact.evidence?.map((ev, idx) => (
                      <div
                        key={idx}
                        className="rounded-lg border p-2 space-y-1"
                        style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                            #{idx + 1}
                          </span>
                          <button
                            type="button"
                            onClick={() => void handleCopy(`ev-${idx}`, ev)}
                            className="bui-icon-btn px-1.5 py-0.5 text-[10px] flex items-center gap-1"
                          >
                            {copiedKey === `ev-${idx}` ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                            <span>{copiedKey === `ev-${idx}` ? "已复制" : "复制"}</span>
                          </button>
                        </div>
                        <pre className="font-mono text-[11px] whitespace-pre-wrap break-all leading-relaxed max-h-36 overflow-y-auto thin-scroll">
                          {ev}
                        </pre>
                      </div>
                    ))}
                  </div>
                )}
              </>
            )}

            {selectedNode.data.kind === "intent" && (
              <>
                <div className="leading-relaxed whitespace-pre-wrap">{selectedNode.data.intent.description}</div>
                <div className="flex flex-wrap gap-1.5 text-[11px] font-mono">
                  <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                    status: {selectedNode.data.intent.status}
                  </span>
                  {selectedNode.data.intent.worker && (
                    <span className="px-2 py-0.5 rounded" style={{ background: "rgba(59, 130, 246, 0.12)", color: "#2563eb" }}>
                      worker: {selectedNode.data.intent.worker}
                    </span>
                  )}
                  {selectedNode.data.intent.lane && (
                    <span className="px-2 py-0.5 rounded" style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}>
                      lane: {selectedNode.data.intent.lane}
                    </span>
                  )}
                </div>
                {selectedNode.data.intent.waitingOn && (
                  <div
                    className="p-2.5 rounded-xl border flex items-center justify-between gap-2"
                    style={{
                      background: "rgba(217, 119, 6, 0.08)",
                      borderColor: "rgba(217, 119, 6, 0.3)",
                    }}
                  >
                    <div className="text-[11.5px] font-mono truncate" style={{ color: "#b45309" }}>
                      等待：{selectedNode.data.intent.waitingOn}
                    </div>
                    {!readOnly && (
                      <button
                        type="button"
                        onClick={() =>
                          void clearLaneWait(
                            `lane-${selectedNode.data.kind === "intent" ? selectedNode.data.intent.lane || "default" : "default"}`,
                          )
                        }
                        className="h-6 px-2 rounded-md text-[11px] font-medium flex items-center gap-1 shrink-0"
                        style={{ background: "var(--bg-surface)", color: "var(--text-primary)" }}
                      >
                        <Unlock className="w-3 h-3" />
                        清除等待
                      </button>
                    )}
                  </div>
                )}
                {selectedNode.data.intent.conclusionNote && (
                  <div className="text-[11.5px] leading-relaxed" style={{ color: "var(--text-secondary)" }}>
                    结论备注：{selectedNode.data.intent.conclusionNote}
                  </div>
                )}
              </>
            )}

            {selectedNode.data.kind === "hint" && (
              <div className="leading-relaxed whitespace-pre-wrap">{selectedNode.data.hint.content}</div>
            )}

            {selectedNode.data.kind === "completion" && (
              <div className="leading-relaxed whitespace-pre-wrap">{selectedNode.data.completion.description}</div>
            )}
          </div>

          {!readOnly && (
            <div
              className="p-2.5 border-t flex items-center gap-1.5 shrink-0"
              style={{ borderColor: "var(--border-hairline)", background: "var(--bg-canvas)" }}
            >
              <input
                type="text"
                value={dispatchText}
                onChange={(e) => setDispatchText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void handleDispatchFromNode();
                  }
                }}
                placeholder={`基于 ${selectedNode.id} 派发新步骤…`}
                className="flex-1 h-8 px-2.5 rounded-lg border bg-transparent outline-none text-[12px]"
                style={{ borderColor: "var(--border-strong)" }}
              />
              <button
                type="button"
                disabled={!dispatchText.trim()}
                onClick={() => void handleDispatchFromNode()}
                className="h-8 px-2.5 rounded-lg text-[11.5px] font-medium flex items-center gap-1 disabled:opacity-40"
                style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
              >
                <Send className="w-3 h-3" />
                派发
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
