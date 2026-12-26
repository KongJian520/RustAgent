import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  Box,
  CheckCircle2,
  Clock,
  Eye,
  Flag,
  Pause,
  Play,
  RefreshCw,
  Search,
  Terminal,
  Wrench,
  X,
} from "lucide-react";
import { useWorkbenchStore } from "@ai-harness/workbench-core";

interface DockerContainerInfo {
  name: string;
  image: string;
  status: string;
  state: string;
}

interface BenchmarkRunSummaryItem {
  runId: string;
  updatedAtMs: number;
  activeChallenges: number;
  totalSeen: number;
  solvedCount: number;
  correctFlagCount: number;
  totalFlagCount: number;
  hasSummary: boolean;
}

interface BenchmarkRunsOverview {
  containers: DockerContainerInfo[];
  runs: BenchmarkRunSummaryItem[];
}

interface ChallengeMonitorItem {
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

interface BenchmarkRunDetail {
  runId: string;
  containers: DockerContainerInfo[];
  challenges: ChallengeMonitorItem[];
  totalElapsedMs?: number | null;
  summaryMeta?: Record<string, unknown> | null;
}

interface ContainerLogsResponse {
  container: string;
  lines: string[];
}

interface LiveSessionEventItem {
  timestampMs: number;
  role: string;
  text: string;
  toolCalls?: string[];
}

interface ChallengeInspectResponse {
  code: string;
  status?: Record<string, unknown> | null;
  board?: Record<string, unknown> | null;
  report?: Record<string, unknown> | null;
  liveGraphMarkdown?: string | null;
  latestSessionId?: string | null;
  liveEvents: LiveSessionEventItem[];
}

interface AnsiSpan {
  text: string;
  color?: string;
  dim?: boolean;
  bold?: boolean;
}

const ANSI_FG_COLORS: Record<number, string> = {
  30: "#6b7280",
  31: "#ef4444",
  32: "#22c55e",
  33: "#eab308",
  34: "#3b82f6",
  35: "#a855f7",
  36: "#06b6d4",
  37: "#cbd5e1",
  90: "#9ca3af",
  91: "#f87171",
  92: "#4ade80",
  93: "#facc15",
  94: "#60a5fa",
  95: "#c084fc",
  96: "#22d3ee",
  97: "#f8fafc",
};

// eslint-disable-next-line no-control-regex
const ANSI_REGEX = /\x1b\[([0-9;]*)m/g;

function parseAnsiLine(line: string): AnsiSpan[] {
  const spans: AnsiSpan[] = [];
  let lastIndex = 0;
  let color: string | undefined;
  let dim = false;
  let bold = false;

  ANSI_REGEX.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = ANSI_REGEX.exec(line)) !== null) {
    if (match.index > lastIndex) {
      spans.push({ text: line.slice(lastIndex, match.index), color, dim, bold });
    }
    const codes = match[1] ? match[1].split(";").map((s) => Number.parseInt(s, 10)) : [0];
    for (const code of codes) {
      if (code === 0 || Number.isNaN(code)) {
        color = undefined;
        dim = false;
        bold = false;
      } else if (code === 1) {
        bold = true;
      } else if (code === 2) {
        dim = true;
      } else if (code === 22) {
        bold = false;
        dim = false;
      } else if (code === 39) {
        color = undefined;
      } else if (code in ANSI_FG_COLORS) {
        color = ANSI_FG_COLORS[code];
      }
    }
    lastIndex = ANSI_REGEX.lastIndex;
  }
  if (lastIndex < line.length) {
    spans.push({ text: line.slice(lastIndex), color, dim, bold });
  }
  return spans;
}

function stripAnsi(line: string): string {
  return line.replace(ANSI_REGEX, "");
}

function AnsiLine({ line }: { line: string }) {
  const spans = useMemo(() => parseAnsiLine(line), [line]);
  return (
    <div className="whitespace-pre-wrap break-all">
      {spans.map((s, idx) => (
        <span
          key={idx}
          style={{
            color: s.color,
            opacity: s.dim ? 0.65 : undefined,
            fontWeight: s.bold ? 600 : undefined,
          }}
        >
          {s.text}
        </span>
      ))}
    </div>
  );
}

function formatDuration(ms: number): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  if (m >= 60) {
    const h = Math.floor(m / 60);
    return `${h}h ${m % 60}m`;
  }
  return m > 0 ? `${m}m ${s}s` : `${s}s`;
}

type InspectTab = "blackboard" | "steps" | "logs" | "raw";

export function BenchmarkMonitorView() {
  const apiBase = useWorkbenchStore((s) => s.apiBase).replace(/\/$/, "");

  const [overview, setOverview] = useState<BenchmarkRunsOverview | null>(null);
  const [selectedRunId, setSelectedRunId] = useState<string>("");
  const [detail, setDetail] = useState<BenchmarkRunDetail | null>(null);
  const [selectedContainer, setSelectedContainer] = useState<string>("");
  const [logs, setLogs] = useState<string[]>([]);
  const [logFilter, setLogFilter] = useState<string>("");
  const [statusFilter, setStatusFilter] = useState<"all" | "running" | "solved" | "other">("all");
  const [autoRefresh, setAutoRefresh] = useState<boolean>(true);
  const [loading, setLoading] = useState<boolean>(false);

  const [inspectCode, setInspectCode] = useState<string | null>(null);
  const [inspectData, setInspectData] = useState<ChallengeInspectResponse | null>(null);
  const [inspectTab, setInspectTab] = useState<InspectTab>("blackboard");
  const [inspectLoading, setInspectLoading] = useState<boolean>(false);

  const logEndRef = useRef<HTMLDivElement | null>(null);

  const fetchInspect = useCallback(
    async (runId: string, code: string) => {
      setInspectLoading(true);
      try {
        const res = await fetch(
          `${apiBase}/api/cyber/runs/${encodeURIComponent(runId)}/boards/${encodeURIComponent(code)}`,
        );
        if (res.ok) {
          setInspectData((await res.json()) as ChallengeInspectResponse);
        }
      } finally {
        setInspectLoading(false);
      }
    },
    [apiBase],
  );

  const refreshAll = useCallback(async () => {
    setLoading(true);
    try {
      const ovRes = await fetch(`${apiBase}/api/cyber/runs`);
      if (ovRes.ok) {
        const ov = (await ovRes.json()) as BenchmarkRunsOverview;
        setOverview(ov);

        const nextRun =
          selectedRunId && ov.runs.some((r) => r.runId === selectedRunId)
            ? selectedRunId
            : (ov.runs[0]?.runId ?? "");
        if (nextRun && nextRun !== selectedRunId) {
          setSelectedRunId(nextRun);
        }

        const nextContainer =
          selectedContainer && ov.containers.some((c) => c.name === selectedContainer)
            ? selectedContainer
            : (ov.containers.find((c) => c.name.startsWith("tsec-run"))?.name ??
              ov.containers[0]?.name ??
              "");
        if (nextContainer && nextContainer !== selectedContainer) {
          setSelectedContainer(nextContainer);
        }

        if (nextRun) {
          const detRes = await fetch(`${apiBase}/api/cyber/runs/${encodeURIComponent(nextRun)}`);
          if (detRes.ok) {
            setDetail((await detRes.json()) as BenchmarkRunDetail);
          }
          if (inspectCode) {
            void fetchInspect(nextRun, inspectCode);
          }
        }

        if (nextContainer) {
          const logRes = await fetch(
            `${apiBase}/api/cyber/containers/${encodeURIComponent(nextContainer)}/logs?tail=250`,
          );
          if (logRes.ok) {
            const payload = (await logRes.json()) as ContainerLogsResponse;
            setLogs(payload.lines);
          }
        }
      }
    } finally {
      setLoading(false);
    }
  }, [apiBase, selectedRunId, selectedContainer, inspectCode, fetchInspect]);

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  useEffect(() => {
    if (!autoRefresh) return;
    const timer = window.setInterval(() => {
      void refreshAll();
    }, 3000);
    return () => window.clearInterval(timer);
  }, [autoRefresh, refreshAll]);

  useEffect(() => {
    logEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [logs.length]);

  const openChallengeInspect = (code: string) => {
    setInspectCode(code);
    setInspectTab("blackboard");
    setInspectData(null);
    if (selectedRunId) {
      void fetchInspect(selectedRunId, code);
    }
  };

  const containers = detail?.containers ?? overview?.containers ?? [];
  const challenges = detail?.challenges ?? [];

  const stats = useMemo(() => {
    const running = challenges.filter((c) => c.state === "running_task" && !c.completed).length;
    const solved = challenges.filter((c) => c.completed || c.correctFlagCount > 0).length;
    const flags = challenges.reduce((sum, c) => sum + c.correctFlagCount, 0);
    const totalFlags = challenges.reduce((sum, c) => sum + c.flagCount, 0);
    return { running, solved, flags, totalFlags };
  }, [challenges]);

  const filteredChallenges = useMemo(() => {
    return challenges.filter((c) => {
      if (statusFilter === "running") return c.state === "running_task" && !c.completed;
      if (statusFilter === "solved") return c.completed || c.correctFlagCount > 0;
      if (statusFilter === "other")
        return !(c.state === "running_task" && !c.completed) && !c.completed && c.correctFlagCount === 0;
      return true;
    });
  }, [challenges, statusFilter]);

  const filteredLogs = useMemo(() => {
    const q = logFilter.trim().toLowerCase();
    if (!q) return logs;
    return logs.filter((line) => stripAnsi(line).toLowerCase().includes(q));
  }, [logs, logFilter]);

  const inspectChallengeLogs = useMemo(() => {
    if (!inspectCode) return [];
    const needle = inspectCode.toLowerCase();
    return logs.filter((line) => stripAnsi(line).toLowerCase().includes(needle));
  }, [logs, inspectCode]);

  const structuredBoard = inspectData?.board as
    | {
        origin?: string;
        goal?: string;
        facts?: { id: string; text?: string; description?: string; status?: string; evidence?: string[]; tags?: string[] }[];
        intents?: { id: string; goal?: string; description?: string; status?: string; owner?: string; lane?: string }[];
        hints?: { id?: string; text?: string; source?: string }[];
      }
    | null
    | undefined;

  return (
    <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
      {/* Header */}
      <div
        className="px-5 py-3.5 border-b flex flex-wrap items-center justify-between gap-3 shrink-0"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2.5">
          <Activity className="w-4 h-4" style={{ color: "var(--status-run)" }} />
          <div>
            <h1 className="text-[14.5px] font-semibold">容器与 TSecBench 实时监控</h1>
            <p className="text-[11.5px]" style={{ color: "var(--text-muted)" }}>
              点击任意题目卡片即可实时查看黑板图谱（Facts / Intents / Hints）与 Worker 工具轨迹
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {overview && overview.runs.length > 0 && (
            <select
              value={selectedRunId}
              onChange={(e) => setSelectedRunId(e.target.value)}
              className="h-8 px-2.5 rounded-lg border text-[12px] font-mono bg-transparent"
              style={{ borderColor: "var(--border-hairline)", color: "var(--text-primary)" }}
            >
              {overview.runs.map((r) => (
                <option key={r.runId} value={r.runId}>
                  {r.runId} ({r.totalSeen} 题)
                </option>
              ))}
            </select>
          )}

          <button
            type="button"
            onClick={() => setAutoRefresh((v) => !v)}
            className="h-8 px-2.5 rounded-lg border text-[12px] inline-flex items-center gap-1.5"
            style={{
              borderColor: "var(--border-hairline)",
              background: autoRefresh ? "var(--bg-subtle)" : "transparent",
              color: "var(--text-primary)",
            }}
          >
            {autoRefresh ? <Pause className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
            <span>{autoRefresh ? "3s 自动刷新" : "已暂停刷新"}</span>
          </button>

          <button
            type="button"
            onClick={() => void refreshAll()}
            className="h-8 px-2.5 rounded-lg border text-[12px] inline-flex items-center gap-1.5"
            style={{ borderColor: "var(--border-hairline)", color: "var(--text-primary)" }}
          >
            <RefreshCw className={`w-3.5 h-3.5 ${loading ? "animate-spin" : ""}`} />
            <span>刷新</span>
          </button>
        </div>
      </div>

      {/* Body */}
      <div className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4">
        {/* Containers + KPI row */}
        <div className="grid grid-cols-1 lg:grid-cols-12 gap-3">
          <div
            className="lg:col-span-6 p-3.5 rounded-xl border space-y-2"
            style={{ borderColor: "var(--border-hairline)", background: "var(--bg-subtle)" }}
          >
            <div className="flex items-center gap-1.5 text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
              <Box className="w-3.5 h-3.5" />
              <span>Docker 容器状态 ({containers.length})</span>
            </div>
            {containers.length > 0 ? (
              <div className="flex flex-wrap gap-2">
                {containers.map((c) => {
                  const isUp = c.state === "running";
                  const selected = selectedContainer === c.name;
                  return (
                    <button
                      key={c.name}
                      type="button"
                      onClick={() => setSelectedContainer(c.name)}
                      className="px-2.5 py-1.5 rounded-lg border text-left transition-colors"
                      style={{
                        borderColor: selected ? "var(--accent-solid)" : "var(--border-hairline)",
                        background: "var(--bg-elevated)",
                      }}
                    >
                      <div className="flex items-center gap-1.5 text-[12px] font-mono">
                        <span
                          className={`w-2 h-2 rounded-full ${isUp ? "dot-pulse" : ""}`}
                          style={{ background: isUp ? "var(--status-run)" : "#dc2626" }}
                        />
                        <span>{c.name}</span>
                      </div>
                      <div className="text-[10.5px] mt-0.5" style={{ color: "var(--text-muted)" }}>
                        {c.status}
                      </div>
                    </button>
                  );
                })}
              </div>
            ) : (
              <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                未检测到 `tsec-*` 容器
              </div>
            )}
          </div>

          <div className="lg:col-span-6 grid grid-cols-2 sm:grid-cols-4 gap-2.5">
            {[
              { label: "进行中", value: String(stats.running), Icon: Activity, color: "var(--status-run)" },
              { label: "已观察题数", value: String(challenges.length), Icon: Clock, color: "var(--text-primary)" },
              { label: "已解出", value: String(stats.solved), Icon: CheckCircle2, color: "var(--status-run)" },
              {
                label: "Flags",
                value: stats.totalFlags > 0 ? `${stats.flags}/${stats.totalFlags}` : String(stats.flags),
                Icon: Flag,
                color: "var(--text-primary)",
              },
            ].map((kpi) => (
              <div
                key={kpi.label}
                className="p-3 rounded-xl border flex flex-col justify-between"
                style={{ borderColor: "var(--border-hairline)", background: "var(--bg-subtle)" }}
              >
                <div className="flex items-center gap-1.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                  <kpi.Icon className="w-3.5 h-3.5" />
                  <span>{kpi.label}</span>
                </div>
                <div className="text-[20px] font-semibold font-mono mt-1" style={{ color: kpi.color }}>
                  {kpi.value}
                </div>
              </div>
            ))}
          </div>
        </div>

        {/* Challenge cards */}
        <div className="space-y-2.5">
          <div className="flex items-center justify-between flex-wrap gap-2">
            <div className="text-[12.5px] font-medium">
              题目实时快照 ({filteredChallenges.length})
            </div>
            <div className="flex items-center gap-1">
              {(
                [
                  ["all", "全部"],
                  ["running", "解题中"],
                  ["solved", "已解出"],
                  ["other", "其他"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setStatusFilter(id)}
                  className="px-2.5 py-1 rounded-lg text-[11.5px] border"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: statusFilter === id ? "var(--bg-subtle)" : "transparent",
                    color: statusFilter === id ? "var(--text-primary)" : "var(--text-muted)",
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {filteredChallenges.length > 0 ? (
            <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-2.5">
              {filteredChallenges.map((c) => {
                const isRunning = c.state === "running_task" && !c.completed;
                const isSolved = c.completed || c.correctFlagCount > 0;
                return (
                  <button
                    key={c.code}
                    type="button"
                    onClick={() => openChallengeInspect(c.code)}
                    className="p-3 rounded-xl border space-y-2 text-left transition-colors hover:opacity-95"
                    style={{
                      borderColor: "var(--border-hairline)",
                      background: isRunning ? "var(--bg-subtle)" : "transparent",
                    }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2 min-w-0">
                        <span
                          className={`w-2 h-2 rounded-full shrink-0 ${isRunning ? "dot-pulse" : ""}`}
                          style={{
                            background: isSolved
                              ? "#16a34a"
                              : isRunning
                                ? "var(--status-run)"
                                : "var(--text-muted)",
                          }}
                        />
                        <span className="text-[13px] font-mono font-semibold truncate">{c.code}</span>
                        {c.taskKind && (
                          <span
                            className="px-1.5 py-0.5 rounded text-[10px] font-mono"
                            style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                          >
                            {c.taskKind}
                            {c.intentId ? `:${c.intentId}` : ""}
                          </span>
                        )}
                      </div>
                      <span className="text-[11px] font-mono shrink-0" style={{ color: "var(--text-muted)" }}>
                        {formatDuration(c.elapsedMs)}
                      </span>
                    </div>

                    <div className="flex items-center justify-between text-[11px] font-mono" style={{ color: "var(--text-secondary)" }}>
                      <span>
                        tasks:{c.tasksDone} · facts:{c.facts} · intents:{c.intents} · hints:{c.hints}
                      </span>
                      <span
                        className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded border text-[10.5px]"
                        style={{ borderColor: "var(--border-hairline)", color: "var(--text-primary)" }}
                      >
                        <Eye className="w-3 h-3" />
                        <span>查看黑板</span>
                      </span>
                    </div>

                    {(c.stopReason || c.error) && (
                      <div className="text-[11px] truncate" style={{ color: c.error ? "#dc2626" : "var(--text-muted)" }}>
                        {c.error ? `error: ${c.error}` : `stop: ${c.stopReason}`}
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          ) : (
            <div
              className="p-6 rounded-xl border text-center text-[12.5px]"
              style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
            >
              当前筛选条件下暂无题目快照
            </div>
          )}
        </div>

        {/* Live container logs with ANSI color rendering */}
        <div
          className="rounded-xl border overflow-hidden flex flex-col"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <div
            className="px-3.5 py-2 border-b flex flex-wrap items-center justify-between gap-2"
            style={{ borderColor: "var(--border-hairline)", background: "var(--bg-subtle)" }}
          >
            <div className="flex items-center gap-2 text-[12px] font-mono">
              <Terminal className="w-3.5 h-3.5" />
              <span>容器日志：{selectedContainer || "未选择"}</span>
              <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                ({filteredLogs.length} 行 · ANSI 彩色已转码)
              </span>
            </div>
            <div className="relative">
              <Search
                className="w-3.5 h-3.5 absolute left-2.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                type="text"
                value={logFilter}
                onChange={(e) => setLogFilter(e.target.value)}
                placeholder="过滤日志 (如 flag / WARN / a-05)"
                className="h-7 pl-7 pr-2.5 rounded-lg border text-[11.5px] font-mono bg-transparent w-56"
                style={{ borderColor: "var(--border-hairline)", color: "var(--text-primary)" }}
              />
            </div>
          </div>

          <div
            className="p-3 font-mono text-[11.5px] leading-relaxed overflow-y-auto max-h-[380px] space-y-0.5"
            style={{ background: "#0f172a", color: "#e2e8f0" }}
          >
            {filteredLogs.length > 0 ? (
              filteredLogs.map((line, i) => (
                <AnsiLine key={`${i}-${line.slice(0, 24)}`} line={line} />
              ))
            ) : (
              <div style={{ color: "#94a3b8" }}>暂无日志输出</div>
            )}
            <div ref={logEndRef} />
          </div>
        </div>
      </div>

      {/* Rich Challenge & Blackboard Inspector Modal */}
      {inspectCode && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          style={{ background: "rgba(0,0,0,0.5)" }}
          onClick={() => setInspectCode(null)}
        >
          <div
            className="w-full max-w-4xl h-[82vh] rounded-2xl border overflow-hidden flex flex-col"
            style={{ borderColor: "var(--border-hairline)", background: "var(--bg-elevated)" }}
            onClick={(e) => e.stopPropagation()}
          >
            <div
              className="px-4 py-3 border-b flex items-center justify-between gap-2 shrink-0"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div className="flex items-center gap-2.5 min-w-0">
                <span className="text-[14px] font-mono font-semibold">
                  题目内部黑板 · {inspectCode}
                </span>
                {inspectData?.latestSessionId && (
                  <span
                    className="px-1.5 py-0.5 rounded text-[10.5px] font-mono truncate"
                    style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                  >
                    {inspectData.latestSessionId}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => selectedRunId && void fetchInspect(selectedRunId, inspectCode)}
                  className="p-1.5 rounded-lg border"
                  style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
                  title="刷新黑板"
                >
                  <RefreshCw className={`w-3.5 h-3.5 ${inspectLoading ? "animate-spin" : ""}`} />
                </button>
                <button
                  type="button"
                  onClick={() => setInspectCode(null)}
                  className="p-1.5 rounded-lg"
                  style={{ color: "var(--text-muted)" }}
                >
                  <X className="w-4 h-4" />
                </button>
              </div>
            </div>

            {/* Tabs */}
            <div
              className="px-4 py-2 border-b flex items-center gap-1.5 shrink-0"
              style={{ borderColor: "var(--border-hairline)", background: "var(--bg-subtle)" }}
            >
              {(
                [
                  ["blackboard", "黑板图谱 (Facts & Intents)"],
                  ["steps", `实时工具轨迹 (${inspectData?.liveEvents.length ?? 0})`],
                  ["logs", `关联容器日志 (${inspectChallengeLogs.length})`],
                  ["raw", "原始 JSON"],
                ] as const
              ).map(([tab, label]) => (
                <button
                  key={tab}
                  type="button"
                  onClick={() => setInspectTab(tab)}
                  className="px-2.5 py-1 rounded-lg text-[12px] border"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: inspectTab === tab ? "var(--bg-elevated)" : "transparent",
                    color: inspectTab === tab ? "var(--text-primary)" : "var(--text-muted)",
                  }}
                >
                  {label}
                </button>
              ))}
            </div>

            {/* Tab Content */}
            <div className="flex-1 min-h-0 overflow-y-auto p-4">
              {inspectTab === "blackboard" && (
                <div className="space-y-4">
                  {structuredBoard ? (
                    <>
                      {structuredBoard.goal && (
                        <div
                          className="p-3 rounded-xl border space-y-1"
                          style={{ borderColor: "var(--border-hairline)", background: "var(--bg-subtle)" }}
                        >
                          <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                            Goal
                          </div>
                          <div className="text-[12.5px] whitespace-pre-wrap">{structuredBoard.goal}</div>
                        </div>
                      )}
                      {Array.isArray(structuredBoard.facts) && (
                        <div className="space-y-1.5">
                          <div className="text-[12px] font-semibold">
                            Confirmed Facts ({structuredBoard.facts.length})
                          </div>
                          {structuredBoard.facts.map((f) => (
                            <div
                              key={f.id}
                              className="p-2.5 rounded-xl border text-[12px] space-y-1"
                              style={{ borderColor: "var(--border-hairline)" }}
                            >
                              <div className="flex items-center gap-2 font-mono text-[11px]">
                                <span className="font-semibold">[{f.id}]</span>
                                {f.status && <span style={{ color: "var(--text-muted)" }}>{f.status}</span>}
                                {f.tags?.map((t) => (
                                  <span
                                    key={t}
                                    className="px-1.5 py-0.2 rounded"
                                    style={{ background: "var(--bg-subtle)" }}
                                  >
                                    {t}
                                  </span>
                                ))}
                              </div>
                              <div>{f.description ?? f.text}</div>
                              {f.evidence && f.evidence.length > 0 && (
                                <pre
                                  className="text-[11px] font-mono p-2 rounded-lg whitespace-pre-wrap break-all"
                                  style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                                >
                                  {f.evidence.join("\n")}
                                </pre>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                      {Array.isArray(structuredBoard.intents) && (
                        <div className="space-y-1.5">
                          <div className="text-[12px] font-semibold">
                            Intents ({structuredBoard.intents.length})
                          </div>
                          {structuredBoard.intents.map((it) => (
                            <div
                              key={it.id}
                              className="p-2.5 rounded-xl border text-[12px] space-y-1"
                              style={{ borderColor: "var(--border-hairline)" }}
                            >
                              <div className="flex items-center gap-2 font-mono text-[11px]">
                                <span className="font-semibold">[{it.id}]</span>
                                {it.status && (
                                  <span
                                    className="px-1.5 py-0.2 rounded"
                                    style={{ background: "var(--bg-subtle)" }}
                                  >
                                    {it.status}
                                  </span>
                                )}
                                {it.owner && <span style={{ color: "var(--text-muted)" }}>{it.owner}</span>}
                              </div>
                              <div>{it.description ?? it.goal}</div>
                            </div>
                          ))}
                        </div>
                      )}
                    </>
                  ) : inspectData?.liveGraphMarkdown ? (
                    <div className="space-y-2">
                      <div className="text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                        实时从运行中 Worker 会话（`sessions/*.jsonl`）提取的最新黑板快照：
                      </div>
                      <pre
                        className="p-3.5 rounded-xl border text-[12px] font-mono leading-relaxed whitespace-pre-wrap break-words"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-subtle)",
                          color: "var(--text-primary)",
                        }}
                      >
                        {inspectData.liveGraphMarkdown}
                      </pre>
                    </div>
                  ) : (
                    <div className="text-[12.5px] text-center py-8" style={{ color: "var(--text-muted)" }}>
                      {inspectLoading ? "正在加载黑板快照…" : "暂未找到该题黑板快照"}
                    </div>
                  )}
                </div>
              )}

              {inspectTab === "steps" && (
                <div className="space-y-2.5">
                  {inspectData && inspectData.liveEvents.length > 0 ? (
                    inspectData.liveEvents.map((ev, idx) => (
                      <div
                        key={`${ev.timestampMs}-${idx}`}
                        className="p-3 rounded-xl border space-y-1.5"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: ev.role === "assistant" ? "var(--bg-subtle)" : "transparent",
                        }}
                      >
                        <div className="flex items-center justify-between text-[11px] font-mono">
                          <span className="inline-flex items-center gap-1.5 font-semibold">
                            <Wrench className="w-3 h-3" />
                            <span>{ev.role}</span>
                          </span>
                          <span style={{ color: "var(--text-muted)" }}>
                            {ev.timestampMs ? new Date(ev.timestampMs).toLocaleTimeString() : ""}
                          </span>
                        </div>
                        {ev.text && (
                          <pre className="text-[11.5px] font-mono whitespace-pre-wrap break-words">
                            {ev.text}
                          </pre>
                        )}
                        {ev.toolCalls && ev.toolCalls.length > 0 && (
                          <div className="space-y-1 pt-1">
                            {ev.toolCalls.map((tc, j) => (
                              <div
                                key={j}
                                className="px-2 py-1 rounded text-[11px] font-mono break-all"
                                style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                              >
                                → {tc}
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    ))
                  ) : (
                    <div className="text-[12.5px] text-center py-8" style={{ color: "var(--text-muted)" }}>
                      暂无工具调用轨迹
                    </div>
                  )}
                </div>
              )}

              {inspectTab === "logs" && (
                <div
                  className="p-3 rounded-xl font-mono text-[11.5px] leading-relaxed space-y-0.5"
                  style={{ background: "#0f172a", color: "#e2e8f0" }}
                >
                  {inspectChallengeLogs.length > 0 ? (
                    inspectChallengeLogs.map((line, i) => <AnsiLine key={i} line={line} />)
                  ) : (
                    <div style={{ color: "#94a3b8" }}>当前日志尾部未匹配到 {inspectCode}</div>
                  )}
                </div>
              )}

              {inspectTab === "raw" && (
                <pre className="text-[11.5px] font-mono whitespace-pre-wrap break-words">
                  {JSON.stringify(
                    {
                      status: inspectData?.status,
                      board: inspectData?.board,
                      report: inspectData?.report,
                    },
                    null,
                    2,
                  )}
                </pre>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
