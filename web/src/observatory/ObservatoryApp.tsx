import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Code2,
  Cpu,
  Flag,
  GitBranch,
  Moon,
  Pause,
  Play,
  RefreshCw,
  Search,
  Sun,
  XCircle,
} from "lucide-react";
import { SolveWarRoomView, type SolveViewMode } from "@ai-harness/domain-cyber-web";
import { MarkdownRenderer } from "../components/MarkdownRenderer";
import { ToolPayloadViewer } from "../components/ToolPayloadViewer";
import { useWorkbenchStore } from "../store/workbenchStore";
import type {
  BoardSnapshot,
  ChatMessageRecord,
  FactItem,
  HintNodeItem,
  IntentNodeItem,
  ToolCallItem,
  WorkbenchSession,
} from "../types/protocol";

interface ProbeChallengeItem {
  code: string;
  state: string;
  taskKind?: string | null;
  intentId?: string | null;
  tasksDone: number;
  facts: number;
  intents: number;
  hints: number;
  completed: boolean;
  elapsedMs: number;
  updatedAtMs: number;
  correctFlagCount: number;
  flagCount: number;
  stopReason?: string | null;
  error?: string | null;
  hasBoard: boolean;
}

interface ProbeAuditItem {
  timestampMs: number;
  kind: string;
  summary: string;
}

interface ProbeOverviewResponse {
  stateDir: string;
  uptimeSecs: number;
  challenges: ProbeChallengeItem[];
  recentAudit: ProbeAuditItem[];
}

interface ParsedFactItem {
  id: string;
  text: string;
  tags: string[];
  evidence?: string | null;
  status: string;
}

interface ParsedIntentItem {
  id: string;
  status: string;
  meta: string;
  description: string;
  note?: string | null;
}

interface StructuredBoardView {
  source: string;
  revision?: number | null;
  origin: string;
  goal: string;
  facts: ParsedFactItem[];
  intents: ParsedIntentItem[];
  hints: string[];
}

interface ProbeSessionEvent {
  timestampMs: number;
  role: string;
  reasoning?: string | null;
  text: string;
  toolCalls?: string[];
}

interface ProbeWorkerSession {
  sessionId: string;
  roleLabel: string;
  updatedAtMs: number;
  events: ProbeSessionEvent[];
}

interface ProbeChallengeDetailResponse {
  code: string;
  status: Record<string, unknown> | null;
  board: Record<string, unknown> | null;
  report: Record<string, unknown> | null;
  structuredBoard: StructuredBoardView | null;
  latestSessionId?: string | null;
  liveEvents: ProbeSessionEvent[];
  sessions: ProbeWorkerSession[];
}

type ViewTab = "dag" | "mind" | "raw";
type QueueFilter = "all" | "running" | "solved";

function fmtMs(ms: number): string {
  const sec = Math.max(0, Math.floor((ms || 0) / 1000));
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return m >= 60 ? `${Math.floor(m / 60)}h ${m % 60}m` : m > 0 ? `${m}m ${s}s` : `${s}s`;
}

function fmtClock(ms: number): string {
  return ms ? new Date(ms).toLocaleTimeString() : "";
}

function normalizeIntentStatus(raw: string): IntentNodeItem["status"] {
  const s = (raw || "").toLowerCase();
  if (s.includes("conclud") || s.includes("done")) return "concluded";
  if (s.includes("claim") || s.includes("run")) return "claimed";
  if (s.includes("abandon")) return "abandoned";
  return "open";
}

function adaptBoardSnapshot(detail: ProbeChallengeDetailResponse | null): BoardSnapshot | null {
  if (!detail?.board) return null;
  const rawBoard = detail.board as {
    origin?: string;
    goal?: string;
    revision?: number;
    facts?: Array<{
      id?: string;
      description?: string;
      evidence?: string[];
      from_intent?: string;
      from_facts?: string[];
      status?: string;
      tags?: string[];
      created_at_ms?: number;
    }>;
    intents?: Array<{
      id?: string;
      description?: string;
      from?: string[];
      after?: string[];
      creator?: string;
      status?: string;
      worker?: string;
      lane?: string;
      waiting_on?: string;
      conclusion_fact?: string;
      conclusion_note?: string;
      created_at_ms?: number;
    }>;
    hints?: Array<{ id?: string; content?: string; creator?: string; created_at_ms?: number }>;
    completion?: {
      from?: string[];
      description?: string;
      by?: string;
      completed_at_ms?: number;
      created_at_ms?: number;
    };
  };

  const intentNodes: IntentNodeItem[] = (rawBoard.intents ?? []).map((it, idx) => ({
    id: it.id || `i${idx + 1}`,
    description: it.description || "",
    from: it.from ?? [],
    after: it.after ?? [],
    creator: it.creator || "reasoner",
    status: normalizeIntentStatus(it.status || "open"),
    worker: it.worker,
    lane: it.lane,
    waitingOn: it.waiting_on,
    conclusionFact: it.conclusion_fact,
    conclusionNote: it.conclusion_note,
    createdAtMs: it.created_at_ms ?? 0,
  }));
  const factProducerByFactId = new Map<string, string>();
  for (const it of intentNodes) {
    if (it.conclusionFact) {
      factProducerByFactId.set(it.conclusionFact, it.id);
    }
  }
  const facts: FactItem[] = (rawBoard.facts ?? []).map((f, idx) => {
    const key = f.id || `f${idx + 1}`;
    return {
      key,
      val: f.description || "",
      source: f.from_intent || factProducerByFactId.get(key) || "blackboard",
      evidence: f.evidence,
      fromIntent: f.from_intent || factProducerByFactId.get(key),
      fromFacts: f.from_facts,
      status: f.status === "retired" ? "retired" : "active",
      tags: f.tags,
      createdAtMs: f.created_at_ms,
    };
  });
  const hints: HintNodeItem[] = (rawBoard.hints ?? []).map((h, idx) => ({
    id: h.id || `h${idx + 1}`,
    content: h.content || "",
    creator: h.creator || "tsecbench",
    createdAtMs: h.created_at_ms ?? 0,
  }));
  const completion = rawBoard.completion
    ? {
        from: rawBoard.completion.from ?? [],
        description: rawBoard.completion.description || "",
        by: rawBoard.completion.by || "system",
        createdAtMs: rawBoard.completion.completed_at_ms ?? rawBoard.completion.created_at_ms ?? 0,
      }
    : undefined;
  return {
    origin: rawBoard.origin || detail.code,
    goal: rawBoard.goal || "",
    revision: rawBoard.revision,
    facts,
    intents: intentNodes.map((i) => i.description),
    intentNodes,
    hints,
    completion,
    lanes: [],
  };
}

function formatToolSummary(name: string, argsJson: string | undefined, fallback: string): string {
  if (!argsJson) return fallback;
  try {
    const obj = JSON.parse(argsJson) as Record<string, unknown>;
    if (name === "exec_command" && typeof obj.program === "string") {
      const args = Array.isArray(obj.args) ? obj.args.map(String).join(" ") : "";
      return `${obj.program}${args ? ` ${args}` : ""}`.trim();
    }
    if (typeof obj.url === "string") {
      const method = typeof obj.method === "string" ? `${obj.method} ` : "";
      return `${method}${obj.url}`;
    }
    if (typeof obj.path === "string") {
      return obj.path;
    }
    if (typeof obj.flag === "string") {
      return obj.flag;
    }
  } catch {
    // fallback to raw summary if truncated JSON
  }
  return fallback;
}

function pairSessionTurns(sess: ProbeWorkerSession, sIdx: number): ChatMessageRecord[] {
  const evs = sess.events ?? [];
  const messages: ChatMessageRecord[] = [];
  for (let i = 0; i < evs.length; i++) {
    const ev = evs[i];
    if (ev.role !== "assistant") continue;
    const tools: ToolCallItem[] = [];
    const calls = ev.toolCalls ?? [];
    let toolOffset = 0;
    calls.forEach((tc, tIdx) => {
      const paren = tc.indexOf("(");
      const name = paren > 0 ? tc.slice(0, paren) : tc;
      const argsJson =
        paren > 0 ? tc.slice(paren + 1, tc.endsWith(")") ? -1 : undefined) : undefined;
      let output: string | undefined;
      let finishedAtMs: number | undefined;
      let status: ToolCallItem["status"] = "done";
      const nextEv = evs[i + 1 + toolOffset];
      if (nextEv && nextEv.role === "tool") {
        output = nextEv.text;
        finishedAtMs = nextEv.timestampMs || undefined;
        if (/exit_code:\s*[1-9]|invalid arguments|failed to spawn|timed out|error:/i.test(nextEv.text)) {
          status = "error";
        }
        toolOffset++;
      }
      tools.push({
        id: `probe-${sIdx}-${i}-${tIdx}`,
        name,
        effect: "exec",
        summary: formatToolSummary(name, argsJson, tc),
        argsJson,
        output,
        status,
        startedAtMs: ev.timestampMs || undefined,
        finishedAtMs,
        agentId: sess.roleLabel,
      });
    });
    messages.push({
      id: `${sess.sessionId}-${i}`,
      role: "assistant",
      tag: sess.roleLabel,
      text: ev.text,
      reasoning: ev.reasoning ?? undefined,
      tools,
      createdAtMs: ev.timestampMs || sess.updatedAtMs,
    });
  }
  return messages;
}

function adaptSessionsToMessages(detail: ProbeChallengeDetailResponse | null): ChatMessageRecord[] {
  const sessions = detail?.sessions ?? [];
  if (sessions.length === 0) return [];
  const ordered = [...sessions].reverse();
  const messages: ChatMessageRecord[] = [];
  ordered.forEach((sess, sIdx) => {
    messages.push(...pairSessionTurns(sess, sIdx));
  });
  return messages;
}

function adaptChallengeToSession(
  item: ProbeChallengeItem | undefined,
  detail: ProbeChallengeDetailResponse | null,
  board: BoardSnapshot | null,
  audit: ProbeAuditItem[],
): WorkbenchSession | null {
  if (!detail || !board) return null;
  const messages = adaptSessionsToMessages(detail);
  const status: WorkbenchSession["status"] =
    item?.completed || (item?.correctFlagCount ?? 0) > 0
      ? "done"
      : item?.state === "running_task"
        ? "running"
        : item?.error
          ? "error"
          : "done";
  const intentNodes = board.intentNodes ?? [];
  const concluded = intentNodes.filter((i) => i.status === "concluded").length;
  const progress =
    status === "done"
      ? 100
      : intentNodes.length > 0
        ? Math.min(95, Math.round((concluded / intentNodes.length) * 100))
        : Math.min(90, (item?.tasksDone ?? 0) * 15);
  return {
    id: `probe:${detail.code}`,
    title: detail.code,
    mode: "solve",
    status,
    url: board.origin ?? detail.code,
    step: item?.tasksDone ?? board.revision ?? 0,
    progress,
    contextPct: 0,
    updatedAt: fmtClock(item?.updatedAtMs ?? 0),
    messages,
    board,
    plan: [],
    jobs: [],
    inbox: [],
    audit: audit.slice(-30).map((a) => ({
      time: fmtClock(a.timestampMs),
      event: a.kind,
      detail: a.summary,
    })),
  };
}

export function ObservatoryApp() {
  const { theme, toggleTheme } = useWorkbenchStore();
  const [overview, setOverview] = useState<ProbeOverviewResponse | null>(null);
  const [selectedCode, setSelectedCode] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProbeChallengeDetailResponse | null>(null);
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<ViewTab>("dag");
  const [warRoomView, setWarRoomView] = useState<SolveViewMode>("dag");
  const [focusNodeId, setFocusNodeId] = useState<string | undefined>(undefined);
  const [queueFilter, setQueueFilter] = useState<QueueFilter>("all");
  const [liveEnabled, setLiveEnabled] = useState(true);
  const [sseState, setSseState] = useState<"idle" | "connecting" | "open" | "reconnecting">("idle");
  const [thinkingOnly, setThinkingOnly] = useState(false);
  const [auditOpen, setAuditOpen] = useState(true);
  const [stickyAudit, setStickyAudit] = useState(true);
  const [auditQuery, setAuditQuery] = useState("");
  const auditRef = useRef<HTMLDivElement | null>(null);
  const selectedCodeRef = useRef<string | null>(null);
  const lastSeqRef = useRef<number>(0);

  useEffect(() => {
    selectedCodeRef.current = selectedCode;
  }, [selectedCode]);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  const fetchDetail = useCallback(async (code: string) => {
    try {
      const res = await fetch(`/api/probe/challenges/${encodeURIComponent(code)}`);
      if (res.ok) {
        const data = (await res.json()) as ProbeChallengeDetailResponse;
        setDetail(data);
      }
    } catch {
      // ignore transient network errors
    }
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const res = await fetch("/api/probe/overview");
      if (res.ok) {
        const data = (await res.json()) as ProbeOverviewResponse;
        setOverview(data);
        setSelectedCode((prev) => {
          if (prev) return prev;
          return data.challenges[0]?.code ?? null;
        });
      }
    } catch {
      // ignore transient network errors
    }
  }, []);

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  useEffect(() => {
    if (selectedCode) {
      void fetchDetail(selectedCode);
    }
  }, [selectedCode, fetchDetail]);

  useEffect(() => {
    if (!liveEnabled) {
      setSseState("idle");
      return;
    }

    let disposed = false;
    let es: EventSource | null = null;
    let reconnectTimer: number | null = null;
    let refreshTimer: number | null = null;
    let pendingOverview = false;
    let pendingDetail = false;
    let retryAttempt = 0;
    const backoffMs = [500, 1000, 2000, 5000];

    const scheduleRefresh = (needOverview: boolean, needDetail: boolean) => {
      if (needOverview) pendingOverview = true;
      if (needDetail) pendingDetail = true;
      if (refreshTimer !== null) return;
      refreshTimer = window.setTimeout(() => {
        refreshTimer = null;
        const doOverview = pendingOverview;
        const doDetail = pendingDetail;
        pendingOverview = false;
        pendingDetail = false;
        if (doOverview) void refreshAll();
        const curCode = selectedCodeRef.current;
        if (doDetail && curCode) void fetchDetail(curCode);
      }, 180);
    };

    const acceptDataSeq = (ev: MessageEvent): boolean => {
      const parsed = Number(ev.lastEventId);
      if (Number.isFinite(parsed) && parsed > 0) {
        if (parsed <= lastSeqRef.current) return false;
        lastSeqRef.current = parsed;
      }
      return true;
    };

    const syncControlSeq = (ev: MessageEvent, payloadSeq?: unknown) => {
      const fromId = Number(ev.lastEventId);
      const fromBody = typeof payloadSeq === "number" ? payloadSeq : NaN;
      const next = Math.max(
        Number.isFinite(fromId) ? fromId : 0,
        Number.isFinite(fromBody) ? fromBody : 0,
      );
      if (next > 0) {
        lastSeqRef.current = next;
      }
    };

    const connect = () => {
      if (disposed) return;
      setSseState(retryAttempt === 0 ? "connecting" : "reconnecting");
      const url =
        lastSeqRef.current > 0
          ? `/api/probe/events?after_seq=${lastSeqRef.current}`
          : "/api/probe/events";
      const source = new EventSource(url);
      es = source;

      source.addEventListener("ready", (raw) => {
        const ev = raw as MessageEvent;
        retryAttempt = 0;
        setSseState("open");
        try {
          const data = JSON.parse(ev.data) as { latest_seq?: number };
          syncControlSeq(ev, data.latest_seq);
        } catch {
          syncControlSeq(ev);
        }
      });

      source.addEventListener("resync", (raw) => {
        const ev = raw as MessageEvent;
        retryAttempt = 0;
        setSseState("open");
        try {
          const data = JSON.parse(ev.data) as { latest_seq?: number };
          syncControlSeq(ev, data.latest_seq);
        } catch {
          syncControlSeq(ev);
        }
        scheduleRefresh(true, true);
      });

      source.addEventListener("audit.appended", (raw) => {
        const ev = raw as MessageEvent;
        if (!acceptDataSeq(ev)) return;
        try {
          const item = JSON.parse(ev.data) as ProbeAuditItem;
          setOverview((prev) => {
            if (!prev) return prev;
            const nextAudit = [...prev.recentAudit, item].slice(-120);
            return { ...prev, recentAudit: nextAudit };
          });
        } catch {
          scheduleRefresh(true, false);
        }
      });

      source.addEventListener("challenge.updated", (raw) => {
        const ev = raw as MessageEvent;
        if (!acceptDataSeq(ev)) return;
        let code: string | null = null;
        try {
          const data = JSON.parse(ev.data) as { code?: string | null };
          code = data.code ?? null;
        } catch {
          // fall back to refreshing both
        }
        const curCode = selectedCodeRef.current;
        scheduleRefresh(true, !code || code === curCode);
      });

      source.addEventListener("overview.updated", (raw) => {
        const ev = raw as MessageEvent;
        if (!acceptDataSeq(ev)) return;
        scheduleRefresh(true, false);
      });

      source.addEventListener("session.activity", (raw) => {
        const ev = raw as MessageEvent;
        if (!acceptDataSeq(ev)) return;
        if (selectedCodeRef.current) {
          scheduleRefresh(false, true);
        }
      });

      source.onerror = () => {
        source.close();
        if (es === source) es = null;
        if (disposed) return;
        setSseState("reconnecting");
        const delay = backoffMs[Math.min(retryAttempt, backoffMs.length - 1)];
        retryAttempt += 1;
        reconnectTimer = window.setTimeout(connect, delay);
      };
    };

    connect();

    return () => {
      disposed = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      if (es) es.close();
      setSseState("idle");
    };
  }, [liveEnabled, refreshAll, fetchDetail]);

  useEffect(() => {
    if (stickyAudit && auditOpen && auditRef.current) {
      auditRef.current.scrollTop = auditRef.current.scrollHeight;
    }
  }, [overview?.recentAudit, stickyAudit, auditOpen]);

  const challenges = overview?.challenges ?? [];
  const runningCount = useMemo(
    () => challenges.filter((c) => c.state === "running_task" && !c.completed).length,
    [challenges],
  );
  const solvedCount = useMemo(
    () => challenges.filter((c) => c.completed || c.correctFlagCount > 0).length,
    [challenges],
  );
  const filteredChallenges = useMemo(() => {
    return challenges.filter((c) => {
      if (queueFilter === "running") return c.state === "running_task" && !c.completed;
      if (queueFilter === "solved") return c.completed || c.correctFlagCount > 0;
      return true;
    });
  }, [challenges, queueFilter]);

  const selectedChallengeItem = useMemo(
    () => challenges.find((c) => c.code === selectedCode),
    [challenges, selectedCode],
  );
  const boardSnapshot = useMemo(() => adaptBoardSnapshot(detail), [detail]);
  const warRoomSession = useMemo(
    () =>
      adaptChallengeToSession(
        selectedChallengeItem,
        detail,
        boardSnapshot,
        overview?.recentAudit ?? [],
      ),
    [selectedChallengeItem, detail, boardSnapshot, overview?.recentAudit],
  );

  const sessions = detail?.sessions ?? [];
  const activeSession = useMemo(() => {
    if (sessions.length === 0) return null;
    return sessions.find((s) => s.sessionId === selectedSessionId) ?? sessions[0];
  }, [sessions, selectedSessionId]);

  const latestThought = useMemo(() => {
    for (const s of sessions) {
      for (let i = s.events.length - 1; i >= 0; i--) {
        if (s.events[i].reasoning) {
          return { roleLabel: s.roleLabel, ts: s.events[i].timestampMs, text: s.events[i].reasoning! };
        }
      }
    }
    return null;
  }, [sessions]);

  const filteredAudit = useMemo(() => {
    const q = auditQuery.trim().toLowerCase();
    return (overview?.recentAudit ?? []).filter(
      (it) => !q || it.kind.toLowerCase().includes(q) || it.summary.toLowerCase().includes(q),
    );
  }, [overview?.recentAudit, auditQuery]);

  return (
    <div className="root">
      {/* Left Sidebar Rail (reuses exact Workbench rail surface) */}
      <aside
        className="w-[320px] shrink-0 h-full flex flex-col border-r"
        style={{
          background: "var(--bg-rail)",
          borderColor: "var(--border-hairline)",
        }}
      >
        {/* Brand Header */}
        <div className="px-4 pt-3.5 pb-2.5 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{
                background: "var(--status-run)",
                boxShadow: "0 0 0 3px rgba(16, 185, 129, 0.18)",
              }}
            />
            <div className="min-w-0">
              <div className="editorial-title text-[16px] leading-tight truncate">TSecBench Observatory</div>
              <div className="text-[10.5px] font-mono truncate" style={{ color: "var(--text-muted)" }}>
                {overview ? `uptime ${fmtMs(overview.uptimeSecs * 1000)}` : "connecting…"}
              </div>
            </div>
          </div>
          <button
            type="button"
            title="切换主题"
            onClick={toggleTheme}
            className="bui-icon-btn p-1.5"
          >
            {theme === "dark" ? <Sun className="w-4 h-4" /> : <Moon className="w-4 h-4" />}
          </button>
        </div>

        {/* KPI Cards */}
        <div className="px-3 pb-2.5 grid grid-cols-3 gap-1.5">
          <div
            className="px-2.5 py-2 rounded-xl border"
            style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
          >
            <div className="text-[10.5px]" style={{ color: "var(--text-muted)" }}>
              解题中
            </div>
            <div className="text-[18px] font-bold font-mono" style={{ color: "#2563eb" }}>
              {runningCount}
            </div>
          </div>
          <div
            className="px-2.5 py-2 rounded-xl border"
            style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
          >
            <div className="text-[10.5px]" style={{ color: "var(--text-muted)" }}>
              已解出
            </div>
            <div className="text-[18px] font-bold font-mono" style={{ color: "var(--status-run)" }}>
              {solvedCount}
            </div>
          </div>
          <div
            className="px-2.5 py-2 rounded-xl border"
            style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
          >
            <div className="text-[10.5px]" style={{ color: "var(--text-muted)" }}>
              已观测
            </div>
            <div className="text-[18px] font-bold font-mono">{challenges.length}</div>
          </div>
        </div>

        {/* Queue Filter Tabs */}
        <div className="px-3 pb-2 flex items-center justify-between gap-2">
          <div
            className="inline-flex p-0.5 rounded-lg w-full"
            style={{ background: "var(--bg-subtle)" }}
          >
            {(
              [
                ["all", "全部"],
                ["running", "解题中"],
                ["solved", "已解出"],
              ] as const
            ).map(([k, label]) => (
              <button
                key={k}
                type="button"
                data-selected={queueFilter === k ? "true" : "false"}
                onClick={() => setQueueFilter(k)}
                className="bui-tab flex-1 py-1 text-[11.5px] font-medium rounded-md"
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {/* Challenge List */}
        <div className="flex-1 min-h-0 overflow-y-auto thin-scroll px-2 pb-3 space-y-1">
          {filteredChallenges.map((c) => {
            const isRun = c.state === "running_task" && !c.completed;
            const isOk = c.completed || c.correctFlagCount > 0;
            const phase = c.taskKind ? `${c.taskKind}${c.intentId ? `:${c.intentId}` : ""}` : c.state;
            const active = selectedCode === c.code;
            return (
              <button
                key={c.code}
                type="button"
                data-active={active ? "true" : "false"}
                onClick={() => {
                  setSelectedCode(c.code);
                  setSelectedSessionId(null);
                }}
                className="bui-nav-item w-full text-left px-2.5 py-2 border transition-colors"
                style={{
                  background: active ? "var(--bg-surface)" : "transparent",
                  borderColor: active ? "var(--border-strong)" : "transparent",
                }}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5 min-w-0">
                    {isOk ? (
                      <CheckCircle2 className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--status-run)" }} />
                    ) : isRun ? (
                      <Activity className="w-3.5 h-3.5 shrink-0 animate-pulse" style={{ color: "#2563eb" }} />
                    ) : (
                      <Cpu className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                    )}
                    <span className="font-mono font-semibold text-[12.5px] truncate">{c.code}</span>
                    <span
                      className="px-1.5 py-0.5 rounded-full text-[10px] font-mono font-medium shrink-0"
                      style={{
                        background: isOk
                          ? "rgba(16, 185, 129, 0.12)"
                          : isRun
                            ? "rgba(37, 99, 235, 0.11)"
                            : "var(--bg-subtle)",
                        color: isOk
                          ? "var(--status-run)"
                          : isRun
                            ? "#2563eb"
                            : "var(--text-secondary)",
                      }}
                    >
                      {phase}
                    </span>
                  </div>
                  <span className="font-mono text-[10.5px] shrink-0" style={{ color: "var(--text-muted)" }}>
                    {fmtMs(c.elapsedMs)}
                  </span>
                </div>
                <div
                  className="mt-1 flex items-center justify-between text-[10.5px] font-mono"
                  style={{ color: "var(--text-muted)" }}
                >
                  <span>
                    tasks:{c.tasksDone} · facts:{c.facts} · intents:{c.intents}
                  </span>
                  {c.flagCount > 0 && (
                    <span className="flex items-center gap-0.5" style={{ color: "var(--status-run)" }}>
                      <Flag className="w-3 h-3" />
                      {c.correctFlagCount}/{c.flagCount}
                    </span>
                  )}
                </div>
              </button>
            );
          })}
          {filteredChallenges.length === 0 && (
            <div className="py-10 text-center text-[12px]" style={{ color: "var(--text-muted)" }}>
              暂无匹配题目
            </div>
          )}
        </div>

        {/* Footer Probe Links */}
        <div
          className="px-3 py-2 border-t flex items-center justify-between text-[11px] font-mono"
          style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
        >
          <a href="/healthz" target="_blank" rel="noreferrer" className="hover:underline">
            /healthz
          </a>
          <a href="/api/probe/overview" target="_blank" rel="noreferrer" className="hover:underline">
            /api/probe/overview
          </a>
        </div>
      </aside>

      {/* Main Floating Inset Canvas (exact Workbench `.app-canvas-wrap` + `.app-main-canvas`) */}
      <div className="app-canvas-wrap">
        <main className="app-main-canvas">
          {/* Top Canvas Header */}
          <header
            className="h-12 px-4 border-b flex items-center justify-between gap-3 shrink-0"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <div className="flex items-center gap-2.5 min-w-0">
              <span className="editorial-title text-[16px] truncate">
                {detail?.code ?? "请选择左侧题目"}
              </span>
              {detail?.structuredBoard && (
                <span
                  className="px-2 py-0.5 rounded-full text-[10.5px] font-mono"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                >
                  {detail.structuredBoard.source}
                  {detail.structuredBoard.revision != null ? ` · rev ${detail.structuredBoard.revision}` : ""}
                </span>
              )}
            </div>

            <div className="flex items-center gap-2">
              <div
                className="inline-flex p-0.5 rounded-lg"
                style={{ background: "var(--bg-subtle)" }}
              >
                <button
                  type="button"
                  data-selected={activeTab === "dag" ? "true" : "false"}
                  onClick={() => setActiveTab("dag")}
                  className="bui-tab px-2.5 py-1 text-[12px] font-medium rounded-md flex items-center gap-1.5"
                >
                  <GitBranch className="w-3.5 h-3.5" />
                  黑板作战室
                </button>
                <button
                  type="button"
                  data-selected={activeTab === "mind" ? "true" : "false"}
                  onClick={() => setActiveTab("mind")}
                  className="bui-tab px-2.5 py-1 text-[12px] font-medium rounded-md flex items-center gap-1.5"
                >
                  <Brain className="w-3.5 h-3.5" />
                  AI 思维流
                </button>
                <button
                  type="button"
                  data-selected={activeTab === "raw" ? "true" : "false"}
                  onClick={() => setActiveTab("raw")}
                  className="bui-tab px-2.5 py-1 text-[12px] font-medium rounded-md flex items-center gap-1.5"
                >
                  <Code2 className="w-3.5 h-3.5" />
                  原始 JSON
                </button>
              </div>

              <button
                type="button"
                onClick={() => setLiveEnabled((v) => !v)}
                className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium flex items-center gap-1"
                style={{
                  borderColor: liveEnabled ? "var(--accent-solid)" : "var(--border-strong)",
                  background: liveEnabled ? "var(--accent-solid)" : "var(--bg-surface)",
                  color: liveEnabled ? "var(--accent-solid-text)" : "var(--text-secondary)",
                }}
              >
                {liveEnabled ? <Pause className="w-3 h-3" /> : <Play className="w-3 h-3" />}
                {!liveEnabled
                  ? "已暂停"
                  : sseState === "open"
                    ? "SSE 实时"
                    : sseState === "reconnecting"
                      ? "重连中…"
                      : "连接中…"}
              </button>

              <button
                type="button"
                onClick={() => {
                  void refreshAll();
                  if (selectedCode) void fetchDetail(selectedCode);
                }}
                className="bui-icon-btn p-1.5 border"
                style={{ borderColor: "var(--border-hairline)" }}
                title="立即刷新"
              >
                <RefreshCw className="w-3.5 h-3.5" />
              </button>
            </div>
          </header>

          {/* Latest AI Thought Banner (visible on DAG tab too so you always see what AI is thinking!) */}
          {activeTab === "dag" && latestThought && (
            <div
              className="px-4 py-2 border-b flex items-center justify-between gap-3 shrink-0"
              style={{
                borderColor: "var(--border-hairline)",
                background: "rgba(201, 100, 66, 0.06)",
              }}
            >
              <div className="flex items-center gap-2 min-w-0 text-[12px]">
                <Brain className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--accent-warm)" }} />
                <span className="font-semibold shrink-0" style={{ color: "var(--accent-warm)" }}>
                  {latestThought.roleLabel} 正在想：
                </span>
                <span className="truncate" style={{ color: "var(--text-primary)" }}>
                  {latestThought.text}
                </span>
              </div>
              <button
                type="button"
                onClick={() => setActiveTab("mind")}
                className="text-[11.5px] font-medium shrink-0 hover:underline"
                style={{ color: "var(--accent-warm)" }}
              >
                查看完整思维流 →
              </button>
            </div>
          )}

          {/* Main Tab Content */}
          <div className="flex-1 min-h-0 relative overflow-hidden flex flex-col">
            {activeTab === "dag" && (
              warRoomSession ? (
                <SolveWarRoomView
                  session={warRoomSession}
                  viewMode={warRoomView}
                  chatOpen={false}
                  focusNodeId={focusNodeId}
                  readOnly
                  onSetViewMode={setWarRoomView}
                  onSetChatOpen={() => {}}
                  onFocusNodeChange={setFocusNodeId}
                  onInspectInDag={(nodeId) => {
                    setWarRoomView("dag");
                    setFocusNodeId(nodeId);
                  }}
                />
              ) : (
                <div className="h-full flex items-center justify-center text-[13px]" style={{ color: "var(--text-muted)" }}>
                  该题尚无黑板快照，等待首个 Worker 写入…
                </div>
              )
            )}

            {activeTab === "mind" && (
              <div className="h-full overflow-y-auto thin-scroll p-4 space-y-3">
                {/* Worker Session Switcher + Thinking-only toggle */}
                <div
                  className="pb-3 border-b flex flex-wrap items-center justify-between gap-2"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  <div className="flex flex-wrap gap-1.5">
                    {sessions.map((s, idx) => {
                      const turns = pairSessionTurns(s, idx);
                      const thoughtCount = turns.filter((t) => Boolean(t.reasoning)).length;
                      const isCur = activeSession?.sessionId === s.sessionId;
                      return (
                        <button
                          key={s.sessionId}
                          type="button"
                          onClick={() => setSelectedSessionId(s.sessionId)}
                          className="px-2.5 py-1 rounded-full text-[11.5px] font-medium border transition-colors"
                          style={{
                            background: isCur ? "var(--accent-warm)" : "var(--bg-surface)",
                            borderColor: isCur ? "var(--accent-warm)" : "var(--border-hairline)",
                            color: isCur ? "#ffffff" : "var(--text-secondary)",
                          }}
                        >
                          {idx === 0 ? "● " : ""}
                          {s.roleLabel}{" "}
                          <span className="font-mono opacity-80">
                            ({thoughtCount} 思考 / {turns.length} 步)
                          </span>
                        </button>
                      );
                    })}
                    {sessions.length === 0 && (
                      <span className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                        暂无 Worker 会话记录
                      </span>
                    )}
                  </div>

                  <label
                    className="text-[12px] flex items-center gap-1.5 cursor-pointer select-none"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    <input
                      type="checkbox"
                      checked={thinkingOnly}
                      onChange={(e) => setThinkingOnly(e.target.checked)}
                    />
                    仅看 AI 思考过程
                  </label>
                </div>

                {/* Paired Assistant Turns (Reasoning + Text + Merged Tool Call/Output Rows) */}
                <div className="space-y-2.5 max-w-4xl">
                  {(activeSession ? pairSessionTurns(activeSession, 0) : [])
                    .filter((turn) => !thinkingOnly || Boolean(turn.reasoning))
                    .map((turn) => (
                      <div
                        key={turn.id}
                        className="rounded-2xl border p-3.5 space-y-2"
                        style={{
                          background: "var(--bg-surface)",
                          borderColor: "var(--border-hairline)",
                        }}
                      >
                        {turn.reasoning && (
                          <div
                            className="rounded-xl px-3.5 py-2.5 border-l-[3px]"
                            style={{
                              background: "rgba(201, 100, 66, 0.07)",
                              borderLeftColor: "var(--accent-warm)",
                            }}
                          >
                            <div
                              className="flex items-center justify-between text-[11px] font-semibold mb-1"
                              style={{ color: "var(--accent-warm)" }}
                            >
                              <span className="flex items-center gap-1.5">
                                <Brain className="w-3.5 h-3.5" />
                                AI 脑内思考 (Reasoning)
                              </span>
                              <span className="font-mono font-normal opacity-80">
                                {fmtClock(turn.createdAtMs)}
                              </span>
                            </div>
                            <div className="text-[12.5px] leading-relaxed whitespace-pre-wrap break-words">
                              {turn.reasoning}
                            </div>
                          </div>
                        )}

                        {turn.text && (
                          <div className="text-[12.5px] leading-relaxed">
                            <MarkdownRenderer content={turn.text} />
                          </div>
                        )}

                        {(turn.tools ?? []).length > 0 && (
                          <div className="space-y-1.5">
                            {(turn.tools ?? []).map((tool) => {
                              const isErr = tool.status === "error";
                              const durMs =
                                tool.startedAtMs && tool.finishedAtMs && tool.finishedAtMs >= tool.startedAtMs
                                  ? tool.finishedAtMs - tool.startedAtMs
                                  : null;
                              const firstLine = (tool.output || "").trim().split("\n")[0]?.slice(0, 72);
                              return (
                                <details
                                  key={tool.id}
                                  className="rounded-xl border transition-colors"
                                  style={{
                                    background: "var(--bg-canvas)",
                                    borderColor: isErr
                                      ? "rgba(220, 38, 38, 0.28)"
                                      : "var(--border-hairline)",
                                  }}
                                >
                                  <summary className="cursor-pointer px-3 py-2 flex items-center justify-between gap-2 text-[12px] list-none select-none">
                                    <span className="flex items-center gap-2 min-w-0">
                                      {isErr ? (
                                        <XCircle className="w-3.5 h-3.5 shrink-0" style={{ color: "#dc2626" }} />
                                      ) : (
                                        <CheckCircle2 className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--status-run)" }} />
                                      )}
                                      <span
                                        className="px-1.5 py-0.5 rounded font-mono text-[10.5px] font-medium shrink-0"
                                        style={{
                                          background: "var(--bg-subtle)",
                                          color: "var(--text-secondary)",
                                        }}
                                      >
                                        {tool.name}
                                      </span>
                                      <span
                                        className="font-mono text-[11.5px] truncate"
                                        style={{ color: "var(--text-primary)" }}
                                      >
                                        {tool.summary}
                                      </span>
                                    </span>
                                    <span
                                      className="flex items-center gap-2 shrink-0 font-mono text-[10.5px]"
                                      style={{ color: isErr ? "#dc2626" : "var(--text-muted)" }}
                                    >
                                      {isErr && firstLine && (
                                        <span className="hidden md:inline max-w-[200px] truncate">
                                          {firstLine}
                                        </span>
                                      )}
                                      {durMs !== null && <span>{durMs >= 1000 ? `${(durMs / 1000).toFixed(1)}s` : `${durMs}ms`}</span>}
                                      <span>{fmtClock(tool.finishedAtMs ?? tool.startedAtMs ?? turn.createdAtMs)}</span>
                                    </span>
                                  </summary>
                                  <div
                                    className="px-3 pb-3 pt-2 border-t"
                                    style={{ borderColor: "var(--border-hairline)" }}
                                  >
                                    <ToolPayloadViewer
                                      toolName={tool.name}
                                      argsJson={tool.argsJson}
                                      output={tool.output}
                                      compact
                                    />
                                  </div>
                                </details>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    ))}
                </div>
              </div>
            )}

            {activeTab === "raw" && (
              <div className="h-full overflow-y-auto thin-scroll p-4">
                <pre
                  className="p-3.5 rounded-xl border text-[11.5px] font-mono whitespace-pre-wrap break-words"
                  style={{
                    background: "var(--bg-surface)",
                    borderColor: "var(--border-hairline)",
                  }}
                >
                  {JSON.stringify(
                    { status: detail?.status, board: detail?.board, report: detail?.report },
                    null,
                    2,
                  )}
                </pre>
              </div>
            )}
          </div>

          {/* Bottom Collapsible Audit Strip */}
          <div
            className="border-t shrink-0"
            style={{ borderColor: "var(--border-hairline)", background: "var(--bg-surface)" }}
          >
            <div className="px-3.5 py-1.5 flex items-center justify-between gap-2">
              <button
                type="button"
                onClick={() => setAuditOpen((v) => !v)}
                className="flex items-center gap-1.5 text-[11.5px] font-mono font-semibold"
                style={{ color: "var(--text-secondary)" }}
              >
                {auditOpen ? <ChevronDown className="w-3.5 h-3.5" /> : <ChevronUp className="w-3.5 h-3.5" />}
                audit.jsonl 实时事件流 ({filteredAudit.length})
              </button>
              <div className="flex items-center gap-2.5">
                <label
                  className="text-[11px] flex items-center gap-1 cursor-pointer"
                  style={{ color: "var(--text-muted)" }}
                >
                  <input
                    type="checkbox"
                    checked={stickyAudit}
                    onChange={(e) => setStickyAudit(e.target.checked)}
                  />
                  粘底
                </label>
                <div
                  className="flex items-center gap-1 px-2 py-0.5 rounded-md border"
                  style={{ borderColor: "var(--border-hairline)", background: "var(--bg-canvas)" }}
                >
                  <Search className="w-3 h-3" style={{ color: "var(--text-muted)" }} />
                  <input
                    type="text"
                    value={auditQuery}
                    onChange={(e) => setAuditQuery(e.target.value)}
                    placeholder="过滤事件…"
                    className="bg-transparent outline-none text-[11px] font-mono w-32"
                  />
                </div>
              </div>
            </div>

            {auditOpen && (
              <div
                ref={auditRef}
                className="h-32 overflow-y-auto thin-scroll px-3.5 py-1.5 border-t font-mono text-[11px] space-y-0.5"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-canvas)",
                }}
              >
                {filteredAudit.map((it, idx) => {
                  const color = it.kind.includes("flag")
                    ? "var(--status-run)"
                    : it.kind.includes("error") || it.kind.includes("denied")
                      ? "#dc2626"
                      : "var(--accent-warm)";
                  return (
                    <div key={`a-${idx}`} className="break-all">
                      <span style={{ color: "var(--text-muted)" }}>[{fmtClock(it.timestampMs)}]</span>{" "}
                      <span style={{ color, fontWeight: 600 }}>{it.kind}</span>{" "}
                      <span>{it.summary}</span>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </main>
      </div>
    </div>
  );
}
