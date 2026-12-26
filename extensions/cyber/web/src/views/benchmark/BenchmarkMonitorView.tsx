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
  const [inspectBoard, setInspectBoard] = useState<{
    code: string;
    data: Record<string, unknown>;
  } | null>(null);

  const logEndRef = useRef<HTMLDivElement | null>(null);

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
  }, [apiBase, selectedRunId, selectedContainer]);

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

  const openBoard = async (code: string) => {
    if (!selectedRunId) return;
    const res = await fetch(
      `${apiBase}/api/cyber/runs/${encodeURIComponent(selectedRunId)}/boards/${encodeURIComponent(code)}`,
    );
    if (res.ok) {
      const data = (await res.json()) as Record<string, unknown>;
      setInspectBoard({ code, data });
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
    return logs.filter((line) => line.toLowerCase().includes(q));
  }, [logs, logFilter]);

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
              只读挂载宿主机状态快照与容器日志流，不影响运行中的评测容器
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
                  <div
                    key={c.code}
                    className="p-3 rounded-xl border space-y-2"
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
                      {c.hasBoard && (
                        <button
                          type="button"
                          onClick={() => void openBoard(c.code)}
                          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded border text-[10.5px]"
                          style={{ borderColor: "var(--border-hairline)", color: "var(--text-primary)" }}
                        >
                          <Eye className="w-3 h-3" />
                          <span>黑板</span>
                        </button>
                      )}
                    </div>

                    {(c.stopReason || c.error) && (
                      <div className="text-[11px] truncate" style={{ color: c.error ? "#dc2626" : "var(--text-muted)" }}>
                        {c.error ? `error: ${c.error}` : `stop: ${c.stopReason}`}
                      </div>
                    )}
                  </div>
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

        {/* Live container logs */}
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
                ({filteredLogs.length} 行)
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
            className="p-3 font-mono text-[11px] leading-relaxed overflow-y-auto max-h-[340px] space-y-0.5"
            style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
          >
            {filteredLogs.length > 0 ? (
              filteredLogs.map((line, i) => (
                <div
                  key={`${i}-${line.slice(0, 24)}`}
                  className="whitespace-pre-wrap break-all"
                  style={{
                    color: line.includes("ERROR")
                      ? "#dc2626"
                      : line.includes("WARN")
                        ? "#d97706"
                        : line.toLowerCase().includes("flag")
                          ? "#16a34a"
                          : undefined,
                  }}
                >
                  {line}
                </div>
              ))
            ) : (
              <div style={{ color: "var(--text-muted)" }}>暂无日志输出</div>
            )}
            <div ref={logEndRef} />
          </div>
        </div>
      </div>

      {/* Board Inspector Modal */}
      {inspectBoard && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          style={{ background: "rgba(0,0,0,0.45)" }}
          onClick={() => setInspectBoard(null)}
        >
          <div
            className="w-full max-w-3xl max-h-[80vh] rounded-2xl border overflow-hidden flex flex-col"
            style={{ borderColor: "var(--border-hairline)", background: "var(--bg-elevated)" }}
            onClick={(e) => e.stopPropagation()}
          >
            <div
              className="px-4 py-3 border-b flex items-center justify-between"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span className="text-[13.5px] font-mono font-semibold">
                黑板快照 · {inspectBoard.code}
              </span>
              <button
                type="button"
                onClick={() => setInspectBoard(null)}
                className="p-1 rounded-lg"
                style={{ color: "var(--text-muted)" }}
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <pre className="flex-1 overflow-auto p-4 text-[11.5px] font-mono whitespace-pre-wrap break-words">
              {JSON.stringify(inspectBoard.data, null, 2)}
            </pre>
          </div>
        </div>
      )}
    </div>
  );
}
