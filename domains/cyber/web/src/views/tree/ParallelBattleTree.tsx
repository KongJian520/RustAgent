import { useMemo, useState } from "react";
import {
  AlertCircle,
  BookmarkCheck,
  Check,
  CheckCircle2,
  ChevronDown,
  Clock,
  Copy,
  ExternalLink,
  FileText,
  Flag,
  GitFork,
  Loader2,
  Pause,
  Play,
  Square,
  Terminal,
  Unlock,
  XCircle,
} from "lucide-react";
import {
  ToolPayloadViewer,
  useWorkbenchStore,
  type FactItem,
  type IntentNodeItem,
  type ToolCallItem,
  type WorkbenchSession,
} from "@ai-harness/workbench-core";
import { clearLaneWait } from "../../api";
import { getCandidateFlags } from "../../types";
import { FlagReviewBar } from "../../warroom/flag-review";

interface WorkerColumn {
  id: string;
  index: number;
  name: string;
  workerLabel?: string;
  status: "running" | "waiting" | "done" | "pending";
  waitingOn?: string | null;
  intents: IntentNodeItem[];
  facts: FactItem[];
  evidenceCount: number;
  doneCount: number;
}

interface ParallelBattleTreeProps {
  session: WorkbenchSession;
  onInspectInDag: (nodeId: string) => void;
}

export function ParallelBattleTree({ session, onInspectInDag }: ParallelBattleTreeProps) {
  const { stopSession, togglePause } = useWorkbenchStore();
  // undefined => follow auto-collapse rule (expanded while running/waiting, auto-collapsed when done)
  const [manualExpanded, setManualExpanded] = useState<Record<string, boolean>>({});
  const [expandedSteps, setExpandedSteps] = useState<Record<string, boolean>>({});
  const [showFactsTable, setShowFactsTable] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const board = session.board;
  const intentNodes = board.intentNodes ?? [];
  const activeFacts = useMemo(
    () => board.facts.filter((f) => f.status !== "retired"),
    [board.facts],
  );
  const factById = useMemo(() => {
    const map = new Map<string, FactItem>();
    for (const f of board.facts) map.set(f.key, f);
    return map;
  }, [board.facts]);

  const columns: WorkerColumn[] = useMemo(() => {
    const groups = new Map<
      string,
      {
        name: string;
        workerLabel?: string;
        waitingOn?: string | null;
        intents: IntentNodeItem[];
      }
    >();

    for (const lane of board.lanes) {
      groups.set(lane.name, {
        name: lane.name,
        waitingOn: lane.waitingOn,
        intents: [],
      });
    }

    for (const intent of intentNodes) {
      const key = intent.lane || intent.worker || "default";
      const entry = groups.get(key) ?? {
        name: key,
        workerLabel: intent.worker,
        waitingOn: intent.waitingOn ?? null,
        intents: [],
      };
      if (intent.worker && !entry.workerLabel) {
        entry.workerLabel = intent.worker;
      }
      if (intent.waitingOn) {
        entry.waitingOn = intent.waitingOn;
      }
      entry.intents.push(intent);
      groups.set(key, entry);
    }

    if (groups.size === 0) {
      return [
        {
          id: "lane-bootstrap",
          index: 1,
          name: "Bootstrap · 初始侦察",
          workerLabel: "bootstrap",
          status:
            session.status === "running"
              ? "running"
              : session.status === "done"
                ? "done"
                : "pending",
          waitingOn: null,
          intents: [],
          facts: activeFacts,
          evidenceCount: activeFacts.reduce((acc, f) => acc + (f.evidence?.length ?? 0), 0),
          doneCount: 0,
        },
      ];
    }

    return Array.from(groups.values()).map((g, i) => {
      const intentIdSet = new Set(g.intents.map((it) => it.id));
      const conclusionFactIds = new Set(
        g.intents.map((it) => it.conclusionFact).filter((x): x is string => Boolean(x)),
      );
      const colFacts = activeFacts.filter(
        (f) =>
          (f.fromIntent && intentIdSet.has(f.fromIntent)) ||
          conclusionFactIds.has(f.key) ||
          (g.workerLabel && f.source === g.workerLabel),
      );
      const evidenceCount = colFacts.reduce((acc, f) => acc + (f.evidence?.length ?? 0), 0);
      const doneCount = g.intents.filter((it) => it.status === "concluded").length;
      const hasClaimed = g.intents.some((it) => it.status === "claimed");
      const hasWaiting = Boolean(g.waitingOn) || g.intents.some((it) => Boolean(it.waitingOn));
      const allFinished =
        g.intents.length > 0 &&
        g.intents.every((it) => it.status === "concluded" || it.status === "abandoned");

      const status: WorkerColumn["status"] = hasWaiting
        ? "waiting"
        : hasClaimed
          ? "running"
          : allFinished
            ? "done"
            : "pending";

      return {
        id: `lane-${g.name}`,
        index: i + 1,
        name: g.name,
        workerLabel: g.workerLabel,
        status,
        waitingOn: g.waitingOn,
        intents: g.intents,
        facts: colFacts,
        evidenceCount,
        doneCount,
      };
    });
  }, [board.lanes, intentNodes, activeFacts, session.status]);

  const runningCols = columns.filter((c) => c.status === "running").length;
  const waitingCols = columns.filter((c) => c.status === "waiting").length;
  const doneCols = columns.filter((c) => c.status === "done").length;
  const totalCols = columns.length;
  const allConverged = totalCols > 0 && doneCols === totalCols;
  const totalEvidence = activeFacts.reduce((acc, f) => acc + (f.evidence?.length ?? 0), 0);
  const flags = getCandidateFlags(session);

  const executedTools: ToolCallItem[] = useMemo(() => {
    const list: ToolCallItem[] = [];
    for (const msg of session.messages) {
      if (msg.tools && msg.tools.length > 0) {
        list.push(...msg.tools);
      }
    }
    return list;
  }, [session.messages]);

  const fallbackConclusion = useMemo(() => {
    if (board.completion) return null;
    for (let i = session.messages.length - 1; i >= 0; i--) {
      const m = session.messages[i];
      if (m.role === "assistant" && m.text.trim()) {
        return m.text.trim();
      }
    }
    return null;
  }, [board.completion, session.messages]);

  const isLaneExpanded = (col: WorkerColumn) => {
    if (manualExpanded[col.id] !== undefined) {
      return manualExpanded[col.id];
    }
    // Auto-collapse completed lanes; keep running/waiting/pending lanes expanded
    return col.status !== "done";
  };

  const toggleLane = (col: WorkerColumn) => {
    const currentlyOpen = isLaneExpanded(col);
    setManualExpanded((prev) => ({ ...prev, [col.id]: !currentlyOpen }));
  };

  const anyDoneExpanded = columns.some((c) => c.status === "done" && isLaneExpanded(c));

  const handleToggleAllDone = () => {
    const nextVal = !anyDoneExpanded;
    setManualExpanded((prev) => {
      const next = { ...prev };
      for (const c of columns) {
        if (c.status === "done") next[c.id] = nextVal;
      }
      return next;
    });
  };

  const toggleStep = (id: string) => {
    setExpandedSteps((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const handleCopy = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId(null), 1300);
    } catch {
      // Clipboard unavailable
    }
  };

  const headerPillStyle =
    session.status === "error"
      ? { background: "rgba(220, 38, 38, 0.1)", color: "#dc2626", dot: "#dc2626", label: "执行异常" }
      : session.status === "done" || allConverged
        ? { background: "rgba(16, 185, 129, 0.12)", color: "#047857", dot: "#10b981", label: "Done" }
        : session.status === "paused"
          ? { background: "rgba(217, 119, 6, 0.14)", color: "#b45309", dot: "#d97706", label: "已暂停" }
          : session.status === "stopped"
            ? { background: "var(--bg-subtle)", color: "var(--text-muted)", dot: "var(--text-muted)", label: "已终止" }
            : runningCols > 0
              ? { background: "rgba(79, 110, 247, 0.12)", color: "#3b5bdb", dot: "#4f6ef7", label: `${runningCols} working` }
              : waitingCols > 0
                ? { background: "rgba(217, 119, 6, 0.14)", color: "#b45309", dot: "#d97706", label: `${waitingCols} waiting` }
                : { background: "rgba(79, 110, 247, 0.12)", color: "#3b5bdb", dot: "#4f6ef7", label: "Planning" };

  return (
    <div className="flex-1 min-h-0 overflow-y-auto thin-scroll battle-tree-canvas px-4 sm:px-6 pt-5 pb-28">
      <div
        className="max-w-[820px] mx-auto rounded-[22px] border overflow-hidden"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          boxShadow: "var(--shadow-composer)",
        }}
      >
        {/* Minimalist Run Card Header */}
        <div className="px-5 py-4 flex items-center justify-between gap-3 flex-wrap">
          <div className="flex items-center gap-3 min-w-0">
            <div
              className="w-10 h-10 rounded-xl flex items-center justify-center shrink-0"
              style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
            >
              <GitFork className="w-5 h-5" />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <span className="text-[15px] font-semibold tracking-tight" style={{ color: "var(--text-primary)" }}>
                  Solve run
                </span>
                <span className="font-mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                  Rev {board.revision ?? session.step}
                </span>
              </div>
              <div className="text-[12.5px] mt-0.5 truncate" style={{ color: "var(--text-muted)" }}>
                {totalCols} 个并行泳道 · 完成后自动折叠为单行结论
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {doneCols > 0 && (
              <button
                type="button"
                onClick={handleToggleAllDone}
                className="h-7 px-2.5 rounded-full border text-[11.5px] font-medium transition-colors hover:bg-black/[0.03]"
                style={{ borderColor: "var(--border-hairline)", color: "var(--text-secondary)" }}
              >
                {anyDoneExpanded ? "折叠已完成" : "展开全部"}
              </button>
            )}
            <span
              className="px-3 py-1 rounded-full text-[12px] font-medium inline-flex items-center gap-1.5"
              style={{ background: headerPillStyle.background, color: headerPillStyle.color }}
            >
              {session.status === "done" || allConverged ? (
                <Check className="w-3.5 h-3.5" />
              ) : (
                <span
                  className={`w-1.5 h-1.5 rounded-full ${session.status === "running" ? "dot-pulse" : ""}`}
                  style={{ background: headerPillStyle.dot }}
                />
              )}
              <span>{headerPillStyle.label}</span>
            </span>
          </div>
        </div>

        {/* Inner Rounded Vertical Tree Timeline */}
        <div className="px-4">
          <div
            className="rounded-2xl border p-4 sm:p-5"
            style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
          >
            {/* Root Goal Node */}
            <div className="flex items-start gap-2.5">
              <span
                className="w-2 h-2 rounded-full mt-2 shrink-0"
                style={{ background: "var(--text-primary)" }}
              />
              <div className="min-w-0 flex-1">
                <h2
                  className="text-[14.5px] font-medium leading-snug break-words"
                  style={{ color: "var(--text-primary)" }}
                >
                  {board.goal || session.title}
                </h2>
                {session.url && (
                  <div className="font-mono text-[11.5px] truncate mt-0.5" style={{ color: "var(--text-muted)" }}>
                    {session.url}
                  </div>
                )}
              </div>
            </div>

            {/* Split Status Line */}
            <div className="mt-2.5 ml-0.5 flex items-center gap-2 text-[12.5px]" style={{ color: "var(--text-muted)" }}>
              {session.status === "running" && intentNodes.length === 0 && executedTools.length === 0 ? (
                <>
                  <Loader2 className="w-3.5 h-3.5 animate-spin text-blue-500 shrink-0" />
                  <span>正在规划并行探索泳道…</span>
                </>
              ) : (
                <>
                  <GitFork className="w-3.5 h-3.5 shrink-0 opacity-75" />
                  <span>
                    已拆解为 {totalCols} 个并行泳道（{doneCols}/{totalCols} 已收敛）
                  </span>
                </>
              )}
            </div>

            {/* Vertical Parallel Branches */}
            <div className="mt-3.5 ml-1.5 pl-4 border-l-2 space-y-3" style={{ borderColor: "var(--border-hairline)" }}>
              {columns.map((col) => {
                const expanded = isLaneExpanded(col);
                const isRunning = col.status === "running";
                const isDone = col.status === "done";
                const isWaiting = col.status === "waiting";
                const latestFact = col.facts[col.facts.length - 1];
                const lastConcludedNote = [...col.intents]
                  .reverse()
                  .find((it) => it.conclusionNote)?.conclusionNote;
                const summaryLine = latestFact?.val || lastConcludedNote;

                const railColor = isDone
                  ? "rgba(16, 185, 129, 0.35)"
                  : isRunning
                    ? "rgba(59, 130, 246, 0.38)"
                    : isWaiting
                      ? "rgba(217, 119, 6, 0.42)"
                      : "var(--border-hairline)";

                return (
                  <div key={col.id} className="relative">
                    {/* Horizontal branch connector tick */}
                    <span
                      aria-hidden="true"
                      className="absolute -left-4 top-[11px] w-3 h-[2px]"
                      style={{ background: railColor }}
                    />

                    {/* Branch Header Row */}
                    <button
                      type="button"
                      onClick={() => toggleLane(col)}
                      className="w-full flex items-center justify-between gap-2 py-0.5 text-left group rounded-lg hover:bg-black/[0.02] px-1 -mx-1 transition-colors"
                    >
                      <div className="flex items-center gap-2 min-w-0">
                        {isDone ? (
                          <CheckCircle2 className="w-4 h-4 text-emerald-600 shrink-0" />
                        ) : isRunning ? (
                          <Loader2 className="w-4 h-4 text-blue-500 animate-spin shrink-0" />
                        ) : isWaiting ? (
                          <AlertCircle className="w-4 h-4 text-amber-600 shrink-0" />
                        ) : (
                          <Clock className="w-4 h-4 shrink-0" style={{ color: "var(--text-muted)" }} />
                        )}
                        <span
                          className="font-mono text-[10.5px] font-semibold px-1.5 py-0.5 rounded shrink-0"
                          style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                        >
                          AGENT {String(col.index).padStart(2, "0")}
                        </span>
                        <span
                          className="text-[13.5px] font-medium truncate"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {col.name}
                        </span>
                      </div>

                      <div className="flex items-center gap-2 shrink-0 font-mono text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                        <span className="hidden sm:inline">
                          {col.intents.length > 0
                            ? `${col.doneCount}/${col.intents.length}`
                            : `${executedTools.length} tools`}
                          {col.facts.length > 0 ? ` · ${col.facts.length}F` : ""}
                        </span>
                        <ChevronDown
                          className="w-3.5 h-3.5 transition-transform duration-200"
                          style={{ transform: expanded ? "rotate(180deg)" : "rotate(0deg)" }}
                        />
                      </div>
                    </button>

                    {/* Smooth Auto-Collapsing Sub-Steps Container (Persistent DOM) */}
                    <div
                      className="grid transition-[grid-template-rows,opacity] duration-300 ease-out"
                      style={{
                        gridTemplateRows: expanded ? "1fr" : "0fr",
                        opacity: expanded ? 1 : 0,
                      }}
                    >
                      <div className="overflow-hidden">
                        <div
                          className="ml-2 pl-4 border-l-2 mt-1.5 mb-1 space-y-1.5 py-0.5"
                          style={{ borderColor: railColor }}
                        >
                          {/* Inline Waiting Warning */}
                          {col.waitingOn && (
                            <div
                              className="rounded-lg px-2.5 py-1.5 flex items-center justify-between gap-2 text-[12px]"
                              style={{ background: "rgba(217, 119, 6, 0.09)", color: "#b45309" }}
                            >
                              <div className="flex items-center gap-1.5 min-w-0">
                                <AlertCircle className="w-3.5 h-3.5 shrink-0" />
                                <span className="truncate">等待中：{col.waitingOn}</span>
                              </div>
                              <button
                                type="button"
                                onClick={() => void clearLaneWait(col.id)}
                                className="h-6 px-2 rounded-md text-[11px] font-medium flex items-center gap-1 shrink-0 border"
                                style={{
                                  background: "var(--bg-surface)",
                                  borderColor: "rgba(217, 119, 6, 0.3)",
                                  color: "var(--text-primary)",
                                }}
                              >
                                <Unlock className="w-3 h-3" />
                                清除等待
                              </button>
                            </div>
                          )}

                          {/* Sub-steps: Intents or Bootstrap Tool Stream */}
                          {col.intents.length === 0 ? (
                            executedTools.length > 0 ? (
                              executedTools.slice(-10).map((tool, idx) => {
                                const toolKey = `tool:${tool.id}`;
                                const stepOpen = Boolean(expandedSteps[toolKey]);
                                const isFlagTool = tool.name === "report_flag";
                                const isToolDone = tool.status === "done";
                                const isToolErr = tool.status === "error";

                                return (
                                  <div key={tool.id} className="space-y-1">
                                    <button
                                      type="button"
                                      onClick={() => toggleStep(toolKey)}
                                      className="w-full py-1 px-1.5 -mx-1.5 rounded-lg flex items-center justify-between gap-2 text-left hover:bg-black/[0.025] transition-colors"
                                    >
                                      <div className="flex items-center gap-2 min-w-0">
                                        {isFlagTool ? (
                                          <Flag className="w-3.5 h-3.5 text-amber-500 shrink-0" />
                                        ) : tool.status === "running" ? (
                                          <Loader2 className="w-3.5 h-3.5 animate-spin text-blue-500 shrink-0" />
                                        ) : isToolDone ? (
                                          <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
                                        ) : isToolErr ? (
                                          <XCircle className="w-3.5 h-3.5 text-red-500 shrink-0" />
                                        ) : (
                                          <Terminal className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                                        )}
                                        <span className="font-mono text-[11px] shrink-0" style={{ color: "var(--text-muted)" }}>
                                          #{idx + 1} {tool.name}
                                        </span>
                                        <span
                                          className="text-[12px] font-mono truncate"
                                          style={{ color: isToolErr ? "#dc2626" : "var(--text-secondary)" }}
                                        >
                                          {tool.summary || tool.name}
                                        </span>
                                      </div>
                                      <span className="text-[10.5px] shrink-0" style={{ color: "var(--text-muted)" }}>
                                        {stepOpen ? "收起" : "详情"}
                                      </span>
                                    </button>

                                    {stepOpen && (
                                      <div
                                        className="ml-5 rounded-xl border p-2.5 space-y-2 text-[11px]"
                                        style={{
                                          background: "var(--bg-surface)",
                                          borderColor: "var(--border-hairline)",
                                        }}
                                      >
                                        <ToolPayloadViewer
                                          toolName={tool.name}
                                          argsJson={tool.argsJson}
                                          output={tool.output}
                                          artifactPath={tool.artifactPath}
                                          compact
                                          maxOutputChars={2400}
                                        />
                                        <div className="flex justify-end">
                                          <button
                                            type="button"
                                            onClick={() => onInspectInDag(toolKey)}
                                            className="inline-flex items-center gap-1 text-[10.5px] hover:underline"
                                            style={{ color: "var(--text-secondary)" }}
                                          >
                                            <span>在图谱中定位</span>
                                            <ExternalLink className="w-3 h-3" />
                                          </button>
                                        </div>
                                      </div>
                                    )}
                                  </div>
                                );
                              })
                            ) : (
                              <div className="text-[12px] py-1" style={{ color: "var(--text-muted)" }}>
                                {session.status === "running"
                                  ? "正在初始化侦察并生成探索意图…"
                                  : "该泳道暂无子步骤"}
                              </div>
                            )
                          ) : (
                            col.intents.map((intent) => {
                              const stepOpen = Boolean(expandedSteps[intent.id]);
                              const concludedFact = intent.conclusionFact
                                ? factById.get(intent.conclusionFact)
                                : undefined;
                              const isClaimed = intent.status === "claimed";
                              const isConcluded = intent.status === "concluded";
                              const isAbandoned = intent.status === "abandoned";

                              return (
                                <div key={intent.id} className="space-y-1">
                                  <button
                                    type="button"
                                    onClick={() => toggleStep(intent.id)}
                                    className="w-full py-1 px-1.5 -mx-1.5 rounded-lg flex items-start justify-between gap-2 text-left hover:bg-black/[0.025] transition-colors"
                                  >
                                    <div className="flex items-start gap-2 min-w-0 flex-1">
                                      <span className="mt-0.5 shrink-0">
                                        {isClaimed ? (
                                          <Loader2 className="w-3.5 h-3.5 animate-spin text-blue-500" />
                                        ) : isConcluded ? (
                                          <Check className="w-3.5 h-3.5 text-emerald-600" />
                                        ) : isAbandoned ? (
                                          <XCircle className="w-3.5 h-3.5" style={{ color: "var(--text-muted)" }} />
                                        ) : (
                                          <Clock className="w-3.5 h-3.5" style={{ color: "var(--text-muted)" }} />
                                        )}
                                      </span>
                                      <div className="min-w-0 flex-1">
                                        <span
                                          className={`text-[12.5px] leading-snug ${isAbandoned ? "line-through opacity-60" : ""}`}
                                          style={{ color: isClaimed ? "var(--text-primary)" : "var(--text-secondary)" }}
                                        >
                                          {intent.description}
                                        </span>
                                      </div>
                                    </div>
                                    <span className="text-[10.5px] font-mono shrink-0 mt-0.5" style={{ color: "var(--text-muted)" }}>
                                      {intent.id} · {stepOpen ? "收起" : "证据"}
                                    </span>
                                  </button>

                                  {stepOpen && (
                                    <div
                                      className="ml-5 rounded-xl border p-2.5 space-y-2 text-[11.5px]"
                                      style={{
                                        background: "var(--bg-surface)",
                                        borderColor: "var(--border-hairline)",
                                      }}
                                    >
                                      {concludedFact ? (
                                        <>
                                          <div className="flex items-center justify-between gap-2">
                                            <span className="inline-flex items-center gap-1 font-mono text-[10.5px] font-semibold text-emerald-600">
                                              <BookmarkCheck className="w-3 h-3" />
                                              产出事实 {concludedFact.key}
                                            </span>
                                            <button
                                              type="button"
                                              onClick={() => onInspectInDag(concludedFact.key)}
                                              className="inline-flex items-center gap-1 text-[10.5px] hover:underline"
                                              style={{ color: "var(--text-secondary)" }}
                                            >
                                              <span>在图谱中查看</span>
                                              <ExternalLink className="w-3 h-3" />
                                            </button>
                                          </div>
                                          <div className="leading-relaxed" style={{ color: "var(--text-primary)" }}>
                                            {concludedFact.val}
                                          </div>
                                          {(concludedFact.evidence?.length ?? 0) > 0 && (
                                            <div className="space-y-1.5">
                                              {concludedFact.evidence?.map((ev, idx) => (
                                                <div
                                                  key={idx}
                                                  className="rounded-lg border p-2 space-y-1"
                                                  style={{
                                                    background: "var(--bg-canvas)",
                                                    borderColor: "var(--border-hairline)",
                                                  }}
                                                >
                                                  <div className="flex items-center justify-between gap-1">
                                                    <span className="font-mono text-[9.5px]" style={{ color: "var(--text-muted)" }}>
                                                      Evidence #{idx + 1}
                                                    </span>
                                                    <button
                                                      type="button"
                                                      onClick={() => void handleCopy(`${intent.id}-${idx}`, ev)}
                                                      className="bui-icon-btn px-1 py-0.5 text-[9.5px] flex items-center gap-0.5"
                                                    >
                                                      {copiedId === `${intent.id}-${idx}` ? (
                                                        <Check className="w-2.5 h-2.5" />
                                                      ) : (
                                                        <Copy className="w-2.5 h-2.5" />
                                                      )}
                                                      <span>{copiedId === `${intent.id}-${idx}` ? "已复制" : "复制"}</span>
                                                    </button>
                                                  </div>
                                                  <pre className="font-mono text-[10.5px] whitespace-pre-wrap break-all leading-relaxed max-h-32 overflow-y-auto thin-scroll">
                                                    {ev}
                                                  </pre>
                                                </div>
                                              ))}
                                            </div>
                                          )}
                                        </>
                                      ) : intent.conclusionNote ? (
                                        <div style={{ color: "var(--text-secondary)" }}>{intent.conclusionNote}</div>
                                      ) : (
                                        <div className="flex items-center justify-between gap-2" style={{ color: "var(--text-muted)" }}>
                                          <span>
                                            {isClaimed ? "Worker 正在调用工具并收集证据…" : "尚未产出结论 Fact"}
                                          </span>
                                          <button
                                            type="button"
                                            onClick={() => onInspectInDag(intent.id)}
                                            className="inline-flex items-center gap-1 text-[10.5px] hover:underline"
                                            style={{ color: "var(--text-secondary)" }}
                                          >
                                            <span>在图谱中定位</span>
                                            <ExternalLink className="w-3 h-3" />
                                          </button>
                                        </div>
                                      )}
                                    </div>
                                  )}
                                </div>
                              );
                            })
                          )}
                        </div>
                      </div>
                    </div>

                    {/* Single-Line Conclusion Fact (Always visible when done, or when collapsed with facts) */}
                    {(isDone || (!expanded && summaryLine)) && summaryLine && (
                      <div className="mt-1 ml-6 flex items-center justify-between gap-2 text-[12.5px]">
                        <div className="flex items-center gap-1.5 min-w-0" style={{ color: "var(--text-secondary)" }}>
                          <Check className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
                          <span className="truncate">{summaryLine}</span>
                        </div>
                        {latestFact && (
                          <button
                            type="button"
                            onClick={() => onInspectInDag(latestFact.key)}
                            className="font-mono text-[10.5px] text-emerald-700 hover:underline shrink-0"
                          >
                            {latestFact.key}
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>

            {/* Integrated Final Answer / Aggregation Section */}
            <div className="mt-4 pt-3.5 border-t space-y-3" style={{ borderColor: "var(--border-hairline)" }}>
              <div className="flex items-center justify-between gap-2 flex-wrap">
                <div className="flex items-center gap-2">
                  {session.status === "error" ? (
                    <XCircle className="w-4 h-4 text-red-500 shrink-0" />
                  ) : board.completion || allConverged ? (
                    <FileText className="w-4 h-4 text-emerald-600 shrink-0" />
                  ) : session.status === "running" ? (
                    <Loader2 className="w-4 h-4 text-blue-500 animate-spin shrink-0" />
                  ) : (
                    <FileText className="w-4 h-4 shrink-0" style={{ color: "var(--text-muted)" }} />
                  )}
                  <span className="text-[13px] font-semibold" style={{ color: "var(--text-primary)" }}>
                    {session.status === "error"
                      ? "执行异常"
                      : board.completion
                        ? "最终结论 · Answer"
                        : session.status === "running"
                          ? "等待收敛汇总 · Aggregating"
                          : "阶段汇总 · Aggregation"}
                  </span>
                </div>

                {activeFacts.length > 0 && (
                  <button
                    type="button"
                    onClick={() => setShowFactsTable((v) => !v)}
                    className="text-[11.5px] font-mono hover:underline"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {showFactsTable ? "收起事实表" : `查看已验证事实 (${activeFacts.length})`}
                  </button>
                )}
              </div>

              {flags.length > 0 && <FlagReviewBar flags={flags} compact />}

              <div className="pl-6 space-y-2.5">
                {board.completion ? (
                  <div
                    className="text-[13.5px] leading-relaxed whitespace-pre-wrap"
                    style={{ color: "var(--text-primary)" }}
                  >
                    {board.completion.description}
                  </div>
                ) : session.status === "error" ? (
                  <div
                    className="rounded-xl border p-3 text-[12px] font-mono whitespace-pre-wrap break-words max-h-48 overflow-y-auto thin-scroll"
                    style={{
                      background: "rgba(220, 38, 38, 0.06)",
                      borderColor: "rgba(220, 38, 38, 0.28)",
                      color: "#991b1b",
                    }}
                  >
                    {fallbackConclusion ||
                      session.audit.find((a) => a.event === "SolveError" || a.event === "SessionError")?.detail ||
                      "任务执行异常中止，请检查模型配置或打开悬浮对话查看详细报错。"}
                  </div>
                ) : fallbackConclusion &&
                  (session.status === "done" || session.status === "paused" || session.status === "stopped") ? (
                  <div
                    className="text-[13px] leading-relaxed whitespace-pre-wrap max-h-52 overflow-y-auto thin-scroll"
                    style={{ color: "var(--text-primary)" }}
                  >
                    {fallbackConclusion}
                  </div>
                ) : (
                  <div className="text-[12.5px]" style={{ color: "var(--text-muted)" }}>
                    {session.status === "running"
                      ? "各并行泳道正在沉淀 Fact 证据，收敛后将直接在此输出综合结论。"
                      : "尚未生成最终结论，可通过下方悬浮输入框注入线索继续推进。"}
                  </div>
                )}

                {showFactsTable && activeFacts.length > 0 && (
                  <div
                    className="rounded-xl border overflow-hidden"
                    style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
                  >
                    <div className="overflow-x-auto">
                      <table className="w-full text-left border-collapse text-[12px]">
                        <thead>
                          <tr
                            className="border-b text-[11px]"
                            style={{
                              background: "var(--bg-subtle)",
                              borderColor: "var(--border-hairline)",
                              color: "var(--text-muted)",
                            }}
                          >
                            <th className="py-1.5 px-3 font-medium w-20">Fact</th>
                            <th className="py-1.5 px-3 font-medium">已验证发现</th>
                            <th className="py-1.5 px-3 font-medium w-24 text-right">证据</th>
                          </tr>
                        </thead>
                        <tbody>
                          {activeFacts.slice(-10).map((fact) => (
                            <tr
                              key={fact.key}
                              onClick={() => onInspectInDag(fact.key)}
                              className="border-b last:border-b-0 cursor-pointer hover:bg-black/[0.02] transition-colors"
                              style={{ borderColor: "var(--border-hairline)" }}
                            >
                              <td className="py-1.5 px-3 font-mono font-semibold text-emerald-600 align-top">
                                {fact.key}
                              </td>
                              <td className="py-1.5 px-3 leading-snug align-top" style={{ color: "var(--text-primary)" }}>
                                <div className="line-clamp-2">{fact.val}</div>
                              </td>
                              <td className="py-1.5 px-3 font-mono text-[11px] text-right align-top" style={{ color: "var(--text-muted)" }}>
                                {fact.evidence?.length ?? 0} 条
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>

        {/* Minimalist Footer Telemetry + Primary Action */}
        <div className="px-5 py-4 flex items-center justify-between gap-4 flex-wrap">
          <div className="flex items-center gap-6 sm:gap-8 flex-wrap">
            <div>
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>Rev</div>
              <div className="text-[14.5px] font-semibold font-mono mt-0.5">{board.revision ?? session.step}</div>
            </div>
            <div>
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>Facts</div>
              <div className="text-[14.5px] font-semibold font-mono mt-0.5">{activeFacts.length}</div>
            </div>
            <div>
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>Evidence</div>
              <div className="text-[14.5px] font-semibold font-mono mt-0.5">{totalEvidence}</div>
            </div>
            <div>
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>Context</div>
              <div className="text-[14.5px] font-semibold font-mono mt-0.5">{session.contextPct}%</div>
            </div>
            <div>
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>Progress</div>
              <div
                className="text-[14.5px] font-semibold font-mono mt-0.5"
                style={{ color: session.progress >= 100 ? "#10b981" : "var(--text-primary)" }}
              >
                {session.progress}%
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {session.status === "running" && (
              <>
                <button
                  type="button"
                  onClick={() => void togglePause()}
                  className="h-9 px-3.5 rounded-full border text-[12.5px] font-medium inline-flex items-center gap-1.5 hover:bg-black/[0.03] transition-colors"
                  style={{ borderColor: "var(--border-strong)", color: "var(--text-primary)" }}
                >
                  <Pause className="w-3.5 h-3.5" />
                  <span>暂停</span>
                </button>
                <button
                  type="button"
                  onClick={() => void stopSession()}
                  className="h-9 px-5 rounded-full text-[13px] font-medium inline-flex items-center gap-1.5 transition-opacity hover:opacity-90"
                  style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                >
                  <Square className="w-3 h-3 fill-current" />
                  <span>Stop</span>
                </button>
              </>
            )}
            {session.status === "paused" && (
              <button
                type="button"
                onClick={() => void togglePause()}
                className="h-9 px-5 rounded-full text-[13px] font-medium inline-flex items-center gap-1.5 transition-opacity hover:opacity-90"
                style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
              >
                <Play className="w-3.5 h-3.5 fill-current" />
                <span>继续执行</span>
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
