import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  Clock,
  Crosshair,
  Flag,
  Layers,
  MessageSquarePlus,
  MoveHorizontal,
  Sparkles,
  Terminal,
  Wrench,
  X,
  XCircle,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import {
  ToolPayloadViewer,
  type FactItem,
  type HintNodeItem,
  type IntentNodeItem,
  type ToolCallItem,
  type WorkbenchSession,
} from "@ai-harness/workbench-core";
import { getCandidateFlags, type CandidateFlagItem } from "../../types";

interface TimelineGanttViewProps {
  session: WorkbenchSession;
  onInspectInDag: (nodeId: string) => void;
}

interface TimelineBar {
  id: string;
  kind: "intent" | "tool" | "agent-span";
  label: string;
  sublabel?: string;
  startMs: number;
  endMs: number;
  estimated: boolean;
  status: string;
  waitingOn?: string;
  dagNodeId?: string;
  agentKey?: string;
  intent?: IntentNodeItem;
  tool?: ToolCallItem;
  linkedFacts?: FactItem[];
  toolCount?: number;
}

interface TimelineMilestone {
  id: string;
  kind: "origin" | "hint" | "flag" | "completion" | "fact";
  label: string;
  detail: string;
  atMs: number;
  status?: string;
  dagNodeId?: string;
  flag?: CandidateFlagItem;
  hint?: HintNodeItem;
  fact?: FactItem;
}

interface PackedBar extends TimelineBar {
  track: number;
  leftPx: number;
  widthPx: number;
}

interface PackedMilestone extends TimelineMilestone {
  track: number;
  leftPx: number;
}

interface AgentSwimlaneGroup {
  id: string;
  agentName: string;
  laneName?: string;
  badge: string;
  status: "running" | "waiting" | "done" | "ready";
  waitingOn?: string | null;
  intentCount: number;
  concludedCount: number;
  toolCount: number;
  errorToolCount: number;
  hasFlagTool: boolean;
  // Main row bars: intents, or a summary activity span when the agent has 0 intents (e.g. Bootstrap)
  mainBars: PackedBar[];
  mainTrackCount: number;
  milestones: PackedMilestone[];
  milestoneTrackCount: number;
  // Collapsible child row: individual tool calls belonging to this agent
  toolBars: PackedBar[];
  toolTrackCount: number;
}

type SelectionRef =
  | { kind: "bar"; id: string }
  | { kind: "milestone"; id: string }
  | null;

const LEFT_COL_PX = 256;
const BAR_TRACK_H = 42;
const MS_TRACK_H = 32;

function formatOffset(ms: number): string {
  const sec = Math.max(0, ms / 1000);
  if (sec < 60) return `+${sec.toFixed(sec < 10 ? 1 : 0)}s`;
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  return `+${m}m${s.toString().padStart(2, "0")}s`;
}

function formatDuration(ms: number): string {
  const sec = Math.max(0, ms / 1000);
  if (sec < 1) return `${Math.max(1, Math.round(ms))}ms`;
  if (sec < 60) return `${sec.toFixed(1)}s`;
  const m = Math.floor(sec / 60);
  const s = Math.round(sec % 60);
  return `${m}m ${s}s`;
}

function formatClock(ms: number): string {
  if (!ms || ms <= 0) return "--:--:--";
  const d = new Date(ms);
  return d.toLocaleTimeString("zh-CN", {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

/**
 * Parses backend `AuditItem.time` (UTC "HH:MM:SS" from `time_label()`) into epoch ms
 * anchored to the session's UTC day, handling midnight wraparound.
 */
function parseAuditUtcMs(hhmmss: string, anchorMs: number): number | null {
  const m = /^(\d{2}):(\d{2}):(\d{2})$/.exec(hhmmss.trim());
  if (!m) return null;
  const daySec = Number(m[1]) * 3600 + Number(m[2]) * 60 + Number(m[3]);
  const dayStartUtc = Math.floor(anchorMs / 86_400_000) * 86_400_000;
  let candidate = dayStartUtc + daySec * 1000;
  if (candidate - anchorMs > 43_200_000) {
    candidate -= 86_400_000;
  } else if (anchorMs - candidate > 43_200_000) {
    candidate += 86_400_000;
  }
  return candidate;
}

function barColors(bar: TimelineBar): {
  bg: string;
  border: string;
  text: string;
  badge: string;
} {
  if (bar.kind === "agent-span") {
    return bar.status === "running"
      ? {
          bg: "rgba(59, 130, 246, 0.16)",
          border: "rgba(37, 99, 235, 0.6)",
          text: "#2563eb",
          badge: "执行中",
        }
      : {
          bg: "rgba(16, 185, 129, 0.16)",
          border: "rgba(5, 150, 105, 0.55)",
          text: "#047857",
          badge: "已完成",
        };
  }

  if (bar.kind === "tool") {
    if (bar.tool?.name === "report_flag") {
      return {
        bg: "rgba(245, 158, 11, 0.22)",
        border: "rgba(217, 119, 6, 0.72)",
        text: "#b45309",
        badge: "Flag 上报",
      };
    }
    if (bar.status === "error") {
      return {
        bg: "rgba(239, 68, 68, 0.16)",
        border: "rgba(220, 38, 38, 0.6)",
        text: "#dc2626",
        badge: "报错",
      };
    }
    if (bar.status === "running") {
      return {
        bg: "rgba(59, 130, 246, 0.2)",
        border: "rgba(37, 99, 235, 0.65)",
        text: "#2563eb",
        badge: "执行中",
      };
    }
    return {
      bg: "rgba(139, 92, 246, 0.16)",
      border: "rgba(124, 58, 237, 0.55)",
      text: "#6d28d9",
      badge: "已完成",
    };
  }

  if (bar.waitingOn) {
    return {
      bg: "rgba(245, 158, 11, 0.18)",
      border: "rgba(217, 119, 6, 0.65)",
      text: "#b45309",
      badge: "等待阻塞",
    };
  }
  switch (bar.status) {
    case "claimed":
      return {
        bg: "rgba(59, 130, 246, 0.18)",
        border: "rgba(37, 99, 235, 0.65)",
        text: "#2563eb",
        badge: "运行中",
      };
    case "concluded":
      return {
        bg: "rgba(16, 185, 129, 0.18)",
        border: "rgba(5, 150, 105, 0.6)",
        text: "#047857",
        badge: "已收敛",
      };
    case "abandoned":
      return {
        bg: "rgba(148, 163, 184, 0.18)",
        border: "rgba(100, 116, 139, 0.45)",
        text: "#64748b",
        badge: "已放弃",
      };
    default:
      return {
        bg: "rgba(245, 158, 11, 0.12)",
        border: "rgba(217, 119, 6, 0.45)",
        text: "#b45309",
        badge: "待认领",
      };
  }
}

function packBarsPx(
  bars: TimelineBar[],
  tMin: number,
  totalSpanMs: number,
  trackWidthPx: number,
  minWidthPx = 140,
): { packed: PackedBar[]; trackCount: number } {
  const sorted = [...bars].sort((a, b) => a.startMs - b.startMs || a.endMs - b.endMs);
  const trackEndPx: number[] = [];
  const padRight = 12;
  const usableWidth = Math.max(200, trackWidthPx - padRight);
  const gapPx = 8;

  const packed: PackedBar[] = sorted.map((bar) => {
    const rawLeft = ((bar.startMs - tMin) / totalSpanMs) * usableWidth;
    const rawRight = ((bar.endMs - tMin) / totalSpanMs) * usableWidth;
    const clampedLeft = Math.max(8, Math.min(usableWidth - minWidthPx, rawLeft));
    const widthPx = Math.min(
      usableWidth - clampedLeft,
      Math.max(minWidthPx, rawRight - rawLeft),
    );
    const visualEnd = clampedLeft + widthPx;

    let chosenTrack = -1;
    for (let t = 0; t < trackEndPx.length; t++) {
      if (trackEndPx[t] + gapPx <= clampedLeft) {
        chosenTrack = t;
        trackEndPx[t] = visualEnd;
        break;
      }
    }
    if (chosenTrack === -1) {
      chosenTrack = trackEndPx.length;
      trackEndPx.push(visualEnd);
    }

    return {
      ...bar,
      track: chosenTrack,
      leftPx: Math.round(clampedLeft),
      widthPx: Math.round(widthPx),
    };
  });

  return { packed, trackCount: trackEndPx.length };
}

function packMilestonesPx(
  milestones: TimelineMilestone[],
  tMin: number,
  totalSpanMs: number,
  trackWidthPx: number,
  minGapPx = 136,
): { packed: PackedMilestone[]; trackCount: number } {
  const sorted = [...milestones].sort((a, b) => a.atMs - b.atMs);
  const trackLastPx: number[] = [];
  const usableWidth = Math.max(200, trackWidthPx - 120);

  const packed: PackedMilestone[] = sorted.map((ms) => {
    const leftPx = Math.round(
      Math.max(8, Math.min(usableWidth, ((ms.atMs - tMin) / totalSpanMs) * usableWidth)),
    );
    let chosenTrack = -1;
    for (let t = 0; t < trackLastPx.length; t++) {
      if (trackLastPx[t] + minGapPx <= leftPx) {
        chosenTrack = t;
        trackLastPx[t] = leftPx;
        break;
      }
    }
    if (chosenTrack === -1) {
      chosenTrack = trackLastPx.length;
      trackLastPx.push(leftPx);
    }
    return { ...ms, track: chosenTrack, leftPx };
  });

  return { packed, trackCount: trackLastPx.length };
}

export function TimelineGanttView({
  session,
  onInspectInDag,
}: TimelineGanttViewProps) {
  const [zoom, setZoom] = useState<number>(1);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [selection, setSelection] = useState<SelectionRef>(null);
  // Per-agent Tools collapse state (default false = expanded so user immediately sees tools, or can collapse per-agent / all)
  const [collapsedAgents, setCollapsedAgents] = useState<Record<string, boolean>>({});
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (session.status !== "running") return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [session.status]);

  const {
    rootMilestones,
    rootMilestoneTrackCount,
    agents,
    tMin,
    totalSpanMs,
    trackWidthPx,
    stats,
  } = useMemo(() => {
    const intentNodes = session.board.intentNodes ?? [];
    const facts = session.board.facts ?? [];
    const hints = session.board.hints ?? [];
    const flags = getCandidateFlags(session);
    const completion = session.board.completion;

    const factByKey = new Map<string, FactItem>();
    for (const f of facts) factByKey.set(f.key, f);

    const totalToolCalls = session.messages.reduce(
      (acc, m) => acc + (m.tools?.length ?? 0),
      0,
    );

    const densityItems = Math.max(intentNodes.length, totalToolCalls, facts.length);
    const baseTrackPx = Math.min(5200, Math.max(1440, densityItems * 155));
    const computedTrackWidthPx = Math.round(baseTrackPx * zoom);

    // Gather all valid timestamps
    const timestamps: number[] = [];
    for (const m of session.messages) {
      if (m.createdAtMs > 0) timestamps.push(m.createdAtMs);
      for (const t of m.tools ?? []) {
        if (t.startedAtMs && t.startedAtMs > 0) timestamps.push(t.startedAtMs);
        if (t.finishedAtMs && t.finishedAtMs > 0) timestamps.push(t.finishedAtMs);
      }
    }
    for (const i of intentNodes) {
      if (i.createdAtMs > 0) timestamps.push(i.createdAtMs);
    }
    for (const f of facts) {
      if (f.createdAtMs && f.createdAtMs > 0) timestamps.push(f.createdAtMs);
    }
    for (const h of hints) {
      if (h.createdAtMs > 0) timestamps.push(h.createdAtMs);
    }
    for (const fl of flags) {
      if (fl.detectedAtMs > 0) timestamps.push(fl.detectedAtMs);
    }
    if (completion?.createdAtMs && completion.createdAtMs > 0) {
      timestamps.push(completion.createdAtMs);
    }

    // Recover real second-level tool start/finish timestamps from `session.audit`
    // for historical sessions recorded before `ToolCallItem.startedAtMs/finishedAtMs` existed.
    const anchorMs = timestamps.length > 0 ? Math.min(...timestamps) : nowMs;
    const auditToolTimes = new Map<string, { startMs?: number; endMs?: number }>();
    for (const entry of session.audit ?? []) {
      if (entry.event === "ToolCallStarted") {
        const callId = /\(([^()]+)\)\s*$/.exec(entry.detail)?.[1];
        const ts = callId ? parseAuditUtcMs(entry.time, anchorMs) : null;
        if (callId && ts !== null) {
          const rec = auditToolTimes.get(callId) ?? {};
          rec.startMs = rec.startMs !== undefined ? Math.min(rec.startMs, ts) : ts;
          auditToolTimes.set(callId, rec);
          timestamps.push(ts);
        }
      } else if (entry.event === "ToolCallFinished") {
        const callId = /^(\S+)\s*->/.exec(entry.detail)?.[1];
        const ts = callId ? parseAuditUtcMs(entry.time, anchorMs) : null;
        if (callId && ts !== null) {
          const rec = auditToolTimes.get(callId) ?? {};
          rec.endMs = rec.endMs !== undefined ? Math.max(rec.endMs, ts) : ts;
          auditToolTimes.set(callId, rec);
          timestamps.push(ts);
        }
      }
    }

    const baseMin = timestamps.length > 0 ? Math.min(...timestamps) : nowMs - 10_000;
    let baseMax = timestamps.length > 0 ? Math.max(...timestamps) : nowMs;
    if (session.status === "running") {
      baseMax = Math.max(baseMax, nowMs);
    }
    if (baseMax - baseMin < 5_000) {
      baseMax = baseMin + 5_000;
    }
    const paddedMax = baseMax + Math.round((baseMax - baseMin) * 0.03);
    const span = Math.max(1000, paddedMax - baseMin);
    const minSyntheticMs = Math.max(800, Math.round(span * 0.025));

    // 1. Root Milestones (Orchestrator)
    const rawRootMilestones: TimelineMilestone[] = [
      {
        id: "ms-origin",
        kind: "origin",
        label: "任务启动",
        detail: session.board.origin || session.url || session.title,
        atMs: baseMin,
        dagNodeId: "origin",
      },
    ];
    for (const h of hints) {
      rawRootMilestones.push({
        id: `ms-hint-${h.id}`,
        kind: "hint",
        label: `线索 ${h.id}`,
        detail: h.content,
        atMs: h.createdAtMs > 0 ? h.createdAtMs : baseMin,
        dagNodeId: `hint:${h.id}`,
        hint: h,
      });
    }
    for (const fl of flags) {
      rawRootMilestones.push({
        id: `ms-flag-${fl.id}`,
        kind: "flag",
        label:
          fl.status === "verified"
            ? "Flag 已确认"
            : fl.status === "rejected"
              ? "Flag 已打回"
              : "发现 Flag",
        detail: fl.value,
        atMs: fl.detectedAtMs > 0 ? fl.detectedAtMs : baseMax,
        status: fl.status,
        dagNodeId: `flag:${fl.id}`,
        flag: fl,
      });
    }
    if (completion) {
      rawRootMilestones.push({
        id: "ms-completion",
        kind: "completion",
        label: "任务收敛",
        detail: completion.description,
        atMs: completion.createdAtMs > 0 ? completion.createdAtMs : baseMax,
        dagNodeId: "completion",
      });
    }
    const packedRootMs = packMilestonesPx(
      rawRootMilestones,
      baseMin,
      span,
      computedTrackWidthPx,
      140,
    );

    // 2. Build all ToolCall bars first so we can attribute each tool to its Agent
    const allToolBars: TimelineBar[] = [];
    const msgsWithTools = session.messages.filter((m) => (m.tools?.length ?? 0) > 0);
    msgsWithTools.forEach((msg, mIdx) => {
      const tools = msg.tools ?? [];
      const nextMsg = msgsWithTools[mIdx + 1];
      const windowStart = msg.createdAtMs > 0 ? msg.createdAtMs : baseMin;
      const windowEnd =
        nextMsg && nextMsg.createdAtMs > windowStart
          ? nextMsg.createdAtMs
          : session.status === "running"
            ? Math.max(nowMs, windowStart + minSyntheticMs)
            : Math.max(baseMax, windowStart + minSyntheticMs);
      const fallbackSlice = Math.max(
        400,
        Math.floor((windowEnd - windowStart) / Math.max(1, tools.length)),
      );

      tools.forEach((tool, tIdx) => {
        const auditSpan = auditToolTimes.get(tool.id);
        const resolvedStart =
          tool.startedAtMs && tool.startedAtMs > 0
            ? tool.startedAtMs
            : auditSpan?.startMs;
        const resolvedEnd =
          tool.finishedAtMs && tool.finishedAtMs > 0
            ? tool.finishedAtMs
            : auditSpan?.endMs;
        const hasExactStart = Boolean(resolvedStart && resolvedStart > 0);
        const hasExactEnd = Boolean(resolvedEnd && resolvedEnd > 0);
        const start = hasExactStart
          ? resolvedStart!
          : windowStart + tIdx * fallbackSlice;
        let end: number;
        if (hasExactEnd && resolvedEnd! >= start) {
          end = resolvedEnd! === start ? start + 400 : Math.max(start + 150, resolvedEnd!);
        } else if (tool.status === "running" && session.status === "running") {
          end = Math.max(nowMs, start + 500);
        } else if (hasExactStart) {
          const nextTool = tools[tIdx + 1];
          const nextStart =
            nextTool?.startedAtMs && nextTool.startedAtMs > 0
              ? nextTool.startedAtMs
              : nextTool
                ? auditToolTimes.get(nextTool.id)?.startMs
                : undefined;
          end =
            nextStart && nextStart > start
              ? nextStart
              : Math.min(paddedMax, start + Math.max(500, fallbackSlice));
        } else {
          end = Math.min(paddedMax, start + Math.max(300, Math.round(fallbackSlice * 0.9)));
        }

        allToolBars.push({
          id: `tool-${tool.id}`,
          kind: "tool",
          label: `${tool.name}${tool.summary ? ` · ${tool.summary}` : ""}`,
          sublabel: tool.effect,
          startMs: Math.min(start, paddedMax - 200),
          endMs: Math.min(paddedMax, Math.max(Math.min(start, paddedMax - 200) + 150, end)),
          estimated: !(hasExactStart && (hasExactEnd || tool.status === "running")),
          status: tool.status,
          dagNodeId: `tool:${tool.id}`,
          agentKey: tool.agentId,
          tool,
        });
      });
    });

    // 3. Group intents by Agent (`worker || lane || "Bootstrap Agent"`)
    interface RawAgentBucket {
      key: string;
      agentName: string;
      laneName?: string;
      intents: IntentNodeItem[];
      intentBars: TimelineBar[];
      milestones: TimelineMilestone[];
      tools: TimelineBar[];
    }

    const agentOrder: string[] = [];
    const agentMap = new Map<string, RawAgentBucket>();
    const ensureAgent = (key: string, agentName: string, laneName?: string): RawAgentBucket => {
      let bucket = agentMap.get(key);
      if (!bucket) {
        bucket = {
          key,
          agentName,
          laneName,
          intents: [],
          intentBars: [],
          milestones: [],
          tools: [],
        };
        agentMap.set(key, bucket);
        agentOrder.push(key);
      }
      return bucket;
    };

    for (const intent of intentNodes) {
      const agentName = intent.worker || intent.lane || "blackboard-worker";
      const bucket = ensureAgent(`agent:${agentName}`, agentName, intent.lane);
      bucket.intents.push(intent);
    }

    // Build intent bars for each Agent
    for (const key of agentOrder) {
      const bucket = agentMap.get(key)!;
      bucket.intents.sort((a, b) => a.createdAtMs - b.createdAtMs);
      bucket.intents.forEach((intent, idx) => {
        const start = intent.createdAtMs > 0 ? intent.createdAtMs : baseMin;
        const linkedFacts = facts.filter((f) => f.fromIntent === intent.id);
        const concludedFact = intent.conclusionFact
          ? factByKey.get(intent.conclusionFact)
          : undefined;
        const nextIntent = bucket.intents[idx + 1];

        let end = start + minSyntheticMs;
        let estimated = true;
        if (concludedFact?.createdAtMs && concludedFact.createdAtMs > start) {
          end = concludedFact.createdAtMs;
          estimated = false;
        } else if (linkedFacts.length > 0) {
          const maxFactTs = Math.max(...linkedFacts.map((f) => f.createdAtMs ?? 0));
          if (maxFactTs > start) {
            end = maxFactTs;
            estimated = false;
          }
        } else if (intent.status === "claimed" && session.status === "running") {
          end = Math.max(nowMs, start + minSyntheticMs);
          estimated = false;
        } else if (nextIntent && nextIntent.createdAtMs > start) {
          end = Math.max(start + minSyntheticMs, nextIntent.createdAtMs - 200);
        } else if (completion?.createdAtMs && completion.createdAtMs > start) {
          end = completion.createdAtMs;
        } else {
          end = Math.max(start + minSyntheticMs, baseMax);
        }

        bucket.intentBars.push({
          id: `intent-${intent.id}`,
          kind: "intent",
          label: `${intent.id} · ${intent.description}`,
          sublabel: intent.lane || intent.creator,
          startMs: start,
          endMs: Math.min(paddedMax, Math.max(start + 500, end)),
          estimated,
          status: intent.status,
          waitingOn: intent.waitingOn,
          dagNodeId: `intent:${intent.id}`,
          agentKey: key,
          intent,
          linkedFacts,
        });

        for (const lf of linkedFacts) {
          if (lf.createdAtMs && lf.createdAtMs > 0) {
            bucket.milestones.push({
              id: `ms-fact-${lf.key}`,
              kind: "fact",
              label: lf.key,
              detail: lf.val,
              atMs: lf.createdAtMs,
              status: lf.status,
              dagNodeId: `fact:${lf.key}`,
              fact: lf,
            });
          }
        }
      });
    }

    // 4. Attribute every ToolCall to its owning Agent
    if (agentOrder.length === 0) {
      // 1-shot Bootstrap mode (or early session without intentNodes yet)
      if (allToolBars.length > 0 || facts.length > 0) {
        const bootstrap = ensureAgent("agent:bootstrap", "Bootstrap · 初始侦察 Agent", "bootstrap");
        bootstrap.tools.push(...allToolBars);
        for (const f of facts) {
          if (f.createdAtMs && f.createdAtMs > 0) {
            bootstrap.milestones.push({
              id: `ms-fact-${f.key}`,
              kind: "fact",
              label: f.key,
              detail: f.val,
              atMs: f.createdAtMs,
              status: f.status,
              dagNodeId: `fact:${f.key}`,
              fact: f,
            });
          }
        }
      }
    } else {
      // Multi-agent mode: match by explicit agentId first, then by active intent time-window overlap
      for (const toolBar of allToolBars) {
        let matchedKey: string | undefined;

        if (toolBar.agentKey) {
          const direct = agentOrder.find(
            (k) => k === `agent:${toolBar.agentKey}` || agentMap.get(k)!.agentName === toolBar.agentKey,
          );
          if (direct) matchedKey = direct;
        }

        if (!matchedKey) {
          // Find agent whose intent bar covers toolBar.startMs
          let bestDist = Number.POSITIVE_INFINITY;
          for (const k of agentOrder) {
            const b = agentMap.get(k)!;
            for (const ib of b.intentBars) {
              if (toolBar.startMs >= ib.startMs - 1500 && toolBar.startMs <= ib.endMs + 1500) {
                matchedKey = k;
                bestDist = 0;
                break;
              }
              const dist = Math.min(
                Math.abs(toolBar.startMs - ib.startMs),
                Math.abs(toolBar.startMs - ib.endMs),
              );
              if (dist < bestDist) {
                bestDist = dist;
                matchedKey = k;
              }
            }
            if (bestDist === 0) break;
          }
        }

        if (matchedKey) {
          agentMap.get(matchedKey)!.tools.push(toolBar);
        } else {
          const fallback = ensureAgent("agent:bootstrap", "Bootstrap · 初始侦察 Agent", "bootstrap");
          fallback.tools.push(toolBar);
        }
      }
    }

    // 5. Pack each Agent group's main row + collapsible tool sub-row
    const builtAgents: AgentSwimlaneGroup[] = agentOrder.map((key, idx) => {
      const bucket = agentMap.get(key)!;
      const waitingIntent = bucket.intents.find((i) => Boolean(i.waitingOn));
      const hasRunningIntent = bucket.intents.some((i) => i.status === "claimed");
      const hasRunningTool = bucket.tools.some((t) => t.status === "running");
      const concludedCount = bucket.intents.filter((i) => i.status === "concluded").length;
      const status: AgentSwimlaneGroup["status"] = waitingIntent
        ? "waiting"
        : hasRunningIntent || hasRunningTool
          ? "running"
          : bucket.intents.length > 0 && concludedCount === bucket.intents.length
            ? "done"
            : bucket.tools.length > 0 && !hasRunningTool
              ? "done"
              : "ready";

      // If agent has no intents (e.g. Bootstrap), synthesize a clean Agent activity bar spanning its tools
      let mainRawBars: TimelineBar[] = bucket.intentBars;
      if (mainRawBars.length === 0 && bucket.tools.length > 0) {
        const minToolStart = Math.min(...bucket.tools.map((t) => t.startMs));
        const maxToolEnd = Math.max(...bucket.tools.map((t) => t.endMs));
        mainRawBars = [
          {
            id: `span-${bucket.key}`,
            kind: "agent-span",
            label: `${bucket.agentName} · ${bucket.tools.length} 次工具调用`,
            startMs: minToolStart,
            endMs: Math.max(minToolStart + 500, maxToolEnd),
            estimated: bucket.tools.every((t) => t.estimated),
            status,
            agentKey: bucket.key,
            toolCount: bucket.tools.length,
          },
        ];
      }

      const packedMain = packBarsPx(mainRawBars, baseMin, span, computedTrackWidthPx, 156);
      const packedMs = packMilestonesPx(
        bucket.milestones,
        baseMin,
        span,
        computedTrackWidthPx,
        96,
      );
      const packedTools = packBarsPx(bucket.tools, baseMin, span, computedTrackWidthPx, 148);

      return {
        id: bucket.key,
        agentName: bucket.agentName,
        laneName: bucket.laneName,
        badge: `AGENT ${String(idx + 1).padStart(2, "0")}`,
        status,
        waitingOn: waitingIntent?.waitingOn ?? null,
        intentCount: bucket.intents.length,
        concludedCount,
        toolCount: bucket.tools.length,
        errorToolCount: bucket.tools.filter((t) => t.status === "error").length,
        hasFlagTool: bucket.tools.some((t) => t.tool?.name === "report_flag"),
        mainBars: packedMain.packed,
        mainTrackCount: packedMain.trackCount,
        milestones: packedMs.packed,
        milestoneTrackCount: packedMs.trackCount,
        toolBars: packedTools.packed,
        toolTrackCount: packedTools.trackCount,
      };
    });

    const blockedCount = intentNodes.filter((i) => Boolean(i.waitingOn)).length;
    const firstFlag =
      flags.length > 0 ? [...flags].sort((a, b) => a.detectedAtMs - b.detectedAtMs)[0] : undefined;

    return {
      rootMilestones: packedRootMs.packed,
      rootMilestoneTrackCount: packedRootMs.trackCount,
      agents: builtAgents,
      tMin: baseMin,
      totalSpanMs: span,
      trackWidthPx: computedTrackWidthPx,
      stats: {
        agentCount: builtAgents.length,
        intentCount: intentNodes.length,
        toolCount: allToolBars.length,
        blockedCount,
        firstFlagOffsetMs:
          firstFlag && firstFlag.detectedAtMs >= baseMin
            ? firstFlag.detectedAtMs - baseMin
            : null,
      },
    };
  }, [session, nowMs, zoom]);

  const allAgentsWithTools = useMemo(
    () => agents.filter((a) => a.toolCount > 0),
    [agents],
  );
  const allCollapsed =
    allAgentsWithTools.length > 0 &&
    allAgentsWithTools.every((a) => Boolean(collapsedAgents[a.id]));

  const toggleAgentTools = (agentId: string) => {
    setCollapsedAgents((prev) => ({ ...prev, [agentId]: !prev[agentId] }));
  };

  const toggleAllTools = () => {
    const nextCollapsed = !allCollapsed;
    const next: Record<string, boolean> = {};
    for (const a of allAgentsWithTools) {
      next[a.id] = nextCollapsed;
    }
    setCollapsedAgents(next);
  };

  // Resolve live selection from latest state
  const { selectedBar, selectedMilestone } = useMemo(() => {
    if (!selection) return { selectedBar: null, selectedMilestone: null };
    if (selection.kind === "bar") {
      for (const a of agents) {
        const foundMain = a.mainBars.find((b) => b.id === selection.id);
        if (foundMain) return { selectedBar: foundMain, selectedMilestone: null };
        const foundTool = a.toolBars.find((b) => b.id === selection.id);
        if (foundTool) return { selectedBar: foundTool, selectedMilestone: null };
      }
    } else {
      const foundRoot = rootMilestones.find((m) => m.id === selection.id);
      if (foundRoot) return { selectedBar: null, selectedMilestone: foundRoot };
      for (const a of agents) {
        const found = a.milestones.find((m) => m.id === selection.id);
        if (found) return { selectedBar: null, selectedMilestone: found };
      }
    }
    return { selectedBar: null, selectedMilestone: null };
  }, [agents, rootMilestones, selection]);

  const ticks = useMemo(() => {
    const count = Math.max(6, Math.round(trackWidthPx / 160));
    const usable = trackWidthPx - 12;
    return Array.from({ length: count + 1 }, (_, i) => {
      const ratio = i / count;
      const ms = tMin + ratio * totalSpanMs;
      return {
        leftPx: Math.round(ratio * usable),
        offsetLabel: formatOffset(ms - tMin),
        clockLabel: formatClock(ms),
      };
    });
  }, [tMin, totalSpanMs, trackWidthPx]);

  const nowLeftPx =
    session.status === "running"
      ? Math.round(
          Math.min(1, Math.max(0, (nowMs - tMin) / totalSpanMs)) * (trackWidthPx - 12),
        )
      : null;

  const renderMilestonePill = (ms: PackedMilestone, topPx: number) => {
    const isSelected = selectedMilestone?.id === ms.id;
    const style =
      ms.kind === "flag"
        ? {
            bg:
              ms.status === "verified"
                ? "rgba(16, 185, 129, 0.18)"
                : ms.status === "rejected"
                  ? "rgba(239, 68, 68, 0.14)"
                  : "rgba(245, 158, 11, 0.22)",
            border:
              ms.status === "verified"
                ? "#059669"
                : ms.status === "rejected"
                  ? "#dc2626"
                  : "#d97706",
            color:
              ms.status === "verified"
                ? "#047857"
                : ms.status === "rejected"
                  ? "#dc2626"
                  : "#b45309",
          }
        : ms.kind === "hint"
          ? {
              bg: "rgba(245, 158, 11, 0.14)",
              border: "#d97706",
              color: "#b45309",
            }
          : ms.kind === "completion"
            ? {
                bg: "rgba(16, 185, 129, 0.16)",
                border: "#059669",
                color: "#047857",
              }
            : ms.kind === "fact"
              ? {
                  bg: "var(--bg-surface)",
                  border: "var(--border-strong)",
                  color: "var(--text-secondary)",
                }
              : {
                  bg: "var(--bg-subtle)",
                  border: "var(--border-strong)",
                  color: "var(--text-primary)",
                };

    return (
      <button
        key={ms.id}
        type="button"
        onClick={() => setSelection({ kind: "milestone", id: ms.id })}
        className="absolute z-[3] h-6 inline-flex items-center gap-1 px-2.5 rounded-full border text-[11px] font-medium transition-transform hover:scale-105"
        style={{
          top: `${topPx}px`,
          left: `${ms.leftPx}px`,
          background: style.bg,
          borderColor: isSelected ? "var(--text-primary)" : style.border,
          color: style.color,
          boxShadow: isSelected
            ? "0 0 0 2px rgba(37,99,235,0.22)"
            : "0 1px 2px rgba(0,0,0,0.05)",
        }}
        title={`${ms.label}: ${ms.detail}`}
      >
        {ms.kind === "flag" ? (
          <Flag className="w-3 h-3 shrink-0" />
        ) : ms.kind === "hint" ? (
          <MessageSquarePlus className="w-3 h-3 shrink-0" />
        ) : ms.kind === "completion" ? (
          <CheckCircle2 className="w-3 h-3 shrink-0" />
        ) : (
          <span className="w-1.5 h-1.5 rounded-full bg-current shrink-0" />
        )}
        <span className="max-w-[120px] truncate">{ms.label}</span>
      </button>
    );
  };

  const renderBarButton = (bar: PackedBar, topPx: number) => {
    const colors = barColors(bar);
    const isSelected = selectedBar?.id === bar.id;
    return (
      <button
        key={bar.id}
        type="button"
        onClick={() => {
          if (bar.kind === "agent-span" && bar.agentKey) {
            toggleAgentTools(bar.agentKey);
          } else {
            setSelection({ kind: "bar", id: bar.id });
          }
        }}
        className="absolute z-[2] h-8 rounded-lg border px-2.5 flex items-center gap-1.5 text-left transition-all hover:brightness-95 overflow-hidden"
        style={{
          top: `${topPx}px`,
          left: `${bar.leftPx}px`,
          width: `${bar.widthPx}px`,
          background: colors.bg,
          borderColor: isSelected ? "var(--text-primary)" : colors.border,
          borderStyle: bar.estimated ? "dashed" : "solid",
          boxShadow: isSelected ? "0 0 0 2px rgba(37,99,235,0.22)" : "none",
          color: colors.text,
        }}
        title={`${bar.label} (${formatDuration(bar.endMs - bar.startMs)}${bar.estimated ? " · 估算" : ""})`}
      >
        {bar.kind === "agent-span" ? (
          <Bot className="w-3.5 h-3.5 shrink-0" />
        ) : bar.kind === "tool" ? (
          bar.tool?.name === "report_flag" ? (
            <Flag className="w-3.5 h-3.5 shrink-0" />
          ) : (
            <Terminal className="w-3.5 h-3.5 shrink-0" />
          )
        ) : bar.status === "concluded" ? (
          <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
        ) : bar.status === "abandoned" ? (
          <XCircle className="w-3.5 h-3.5 shrink-0" />
        ) : (
          <span className="w-1.5 h-1.5 rounded-full bg-current shrink-0 dot-pulse" />
        )}
        <span className="text-[11.5px] font-medium truncate">{bar.label}</span>
        {bar.widthPx >= 150 && (
          <span className="ml-auto text-[10px] font-mono opacity-75 shrink-0 pl-1">
            {formatDuration(bar.endMs - bar.startMs)}
          </span>
        )}
      </button>
    );
  };

  return (
    <div
      className="flex-1 min-h-0 flex flex-col overflow-hidden"
      style={{ background: "var(--bg-canvas)" }}
    >
      {/* Top Toolbar & Telemetry Summary */}
      <div
        className="px-4 py-2.5 border-b flex items-center justify-between gap-3 flex-wrap shrink-0"
        style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2 flex-wrap">
          {allAgentsWithTools.length > 0 && (
            <button
              type="button"
              onClick={toggleAllTools}
              className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium flex items-center gap-1.5 transition-colors hover:opacity-85"
              style={{
                background: "var(--bg-subtle)",
                borderColor: "var(--border-hairline)",
                color: "var(--text-primary)",
              }}
            >
              {allCollapsed ? (
                <ChevronsUpDown className="w-3.5 h-3.5" />
              ) : (
                <ChevronsDownUp className="w-3.5 h-3.5" />
              )}
              <span>{allCollapsed ? "全部展开 Tools" : "全部折叠 Tools"}</span>
            </button>
          )}

          <div
            className="flex items-center gap-2 text-[11.5px] font-mono"
            style={{ color: "var(--text-secondary)" }}
          >
            <span
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md"
              style={{ background: "var(--bg-subtle)" }}
            >
              <Bot className="w-3 h-3" />
              {stats.agentCount} Agent · {stats.toolCount} Tools
            </span>
            <span
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md"
              style={{ background: "var(--bg-subtle)" }}
            >
              <Clock className="w-3 h-3" />
              总跨度 {formatDuration(totalSpanMs)}
            </span>
            {stats.blockedCount > 0 && (
              <span
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md"
                style={{ background: "rgba(217, 119, 6, 0.14)", color: "#b45309" }}
              >
                <AlertTriangle className="w-3 h-3" />
                {stats.blockedCount} 处阻塞
              </span>
            )}
            {stats.firstFlagOffsetMs !== null && (
              <span
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md"
                style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
              >
                <Flag className="w-3 h-3" />
                首个 Flag {formatOffset(stats.firstFlagOffsetMs)}
              </span>
            )}
          </div>
        </div>

        {/* Zoom & Horizontal Scroll Hint */}
        <div className="flex items-center gap-2">
          <span
            className="hidden lg:inline-flex items-center gap-1 text-[11px] px-2 py-0.5 rounded-md"
            style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
            title="支持触控板左右滑动或 Shift + 滚轮横向浏览时间轴"
          >
            <MoveHorizontal className="w-3 h-3" />
            支持横向滑动
          </span>

          <div
            className="inline-flex items-center rounded-lg border p-0.5 text-[11px] font-mono"
            style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
          >
            <button
              type="button"
              onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.5).toFixed(1))))}
              disabled={zoom <= 0.5}
              className="p-1 rounded hover:opacity-80 disabled:opacity-35"
              title="缩小时间轴"
            >
              <ZoomOut className="w-3.5 h-3.5" />
            </button>
            <span className="px-2" style={{ color: "var(--text-secondary)" }}>
              {zoom.toFixed(1)}×
            </span>
            <button
              type="button"
              onClick={() => setZoom((z) => Math.min(4, Number((z + 0.5).toFixed(1))))}
              disabled={zoom >= 4}
              className="p-1 rounded hover:opacity-80 disabled:opacity-35"
              title="放大时间轴"
            >
              <ZoomIn className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
      </div>

      {/* Main Horizontally + Vertically Scrollable Gantt Canvas */}
      <div className="flex-1 min-h-0 flex overflow-hidden">
        <div
          ref={scrollContainerRef}
          onWheel={(e) => {
            if (e.shiftKey && Math.abs(e.deltaY) > 0 && scrollContainerRef.current) {
              scrollContainerRef.current.scrollLeft += e.deltaY;
            }
          }}
          className="flex-1 min-w-0 overflow-x-auto overflow-y-auto thin-scroll pb-24"
        >
          <div style={{ width: `${LEFT_COL_PX + trackWidthPx}px` }}>
            {/* Sticky Time Ruler Header */}
            <div
              className="sticky top-0 z-20 flex border-b"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-hairline)",
              }}
            >
              <div
                className="sticky left-0 z-30 shrink-0 px-3.5 py-2.5 border-r text-[11px] font-semibold uppercase tracking-wide flex items-center gap-1.5"
                style={{
                  width: `${LEFT_COL_PX}px`,
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                  boxShadow: "4px 0 8px -4px rgba(0,0,0,0.08)",
                }}
              >
                <Layers className="w-3.5 h-3.5" />
                <span>Agent 泳道 / Tools</span>
              </div>
              <div
                className="relative h-11 shrink-0"
                style={{ width: `${trackWidthPx}px` }}
              >
                {ticks.map((tick, idx) => (
                  <div
                    key={idx}
                    className="absolute top-0 bottom-0 flex flex-col justify-center"
                    style={{
                      left: `${tick.leftPx}px`,
                      transform:
                        idx === 0
                          ? "translateX(8px)"
                          : idx === ticks.length - 1
                            ? "translateX(calc(-100% - 6px))"
                            : "translateX(-50%)",
                    }}
                  >
                    <span
                      className="text-[11px] font-mono font-medium leading-tight whitespace-nowrap"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {tick.offsetLabel}
                    </span>
                    <span
                      className="text-[9.5px] font-mono leading-tight whitespace-nowrap"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {tick.clockLabel}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* Row 0: Orchestrator Milestones */}
            <div
              className="flex border-b"
              style={{
                borderColor: "var(--border-hairline)",
                background: "rgba(16, 185, 129, 0.025)",
              }}
            >
              <div
                className="sticky left-0 z-10 shrink-0 px-3.5 py-3 border-r flex flex-col justify-center gap-1"
                style={{
                  width: `${LEFT_COL_PX}px`,
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-surface)",
                  boxShadow: "4px 0 8px -4px rgba(0,0,0,0.08)",
                }}
              >
                <div className="flex items-center gap-1.5 min-w-0">
                  <Sparkles className="w-3.5 h-3.5 shrink-0 text-emerald-600" />
                  <span
                    className="text-[12px] font-semibold truncate"
                    style={{ color: "var(--text-primary)" }}
                  >
                    主控里程碑 · ORCHESTRATOR
                  </span>
                </div>
                <div
                  className="text-[10.5px] font-mono truncate"
                  style={{ color: "var(--text-muted)" }}
                >
                  {(session.board.hints ?? []).length} 线索 · {getCandidateFlags(session).length} Flag
                  {session.board.completion ? " · 已收敛" : ""}
                </div>
              </div>

              <div
                className="relative shrink-0"
                style={{
                  width: `${trackWidthPx}px`,
                  height: `${Math.max(58, rootMilestoneTrackCount * MS_TRACK_H + 22)}px`,
                }}
              >
                {ticks.map((tick, idx) => (
                  <div
                    key={idx}
                    className="absolute top-0 bottom-0 w-px pointer-events-none"
                    style={{
                      left: `${tick.leftPx}px`,
                      background: "var(--border-hairline)",
                      opacity: 0.5,
                    }}
                  />
                ))}
                {nowLeftPx !== null && (
                  <div
                    className="absolute top-0 bottom-0 w-0.5 pointer-events-none z-[5]"
                    style={{ left: `${nowLeftPx}px`, background: "#2563eb", opacity: 0.65 }}
                  />
                )}
                {rootMilestones.map((ms) =>
                  renderMilestonePill(ms, 12 + ms.track * MS_TRACK_H),
                )}
              </div>
            </div>

            {/* Agent Swimlane Groups (each with collapsible Tools sub-row) */}
            {agents.length === 0 ? (
              <div
                className="p-10 text-center text-[13px]"
                style={{ color: "var(--text-muted)" }}
              >
                等待 Agent 启动或产生执行记录…
              </div>
            ) : (
              agents.map((agent) => {
                const isToolsCollapsed = Boolean(collapsedAgents[agent.id]);
                const mainBarH = agent.mainTrackCount * BAR_TRACK_H;
                const msBandH = agent.milestoneTrackCount * MS_TRACK_H;
                const bandGap = mainBarH > 0 && msBandH > 0 ? 10 : 0;
                const mainRowHeight = Math.max(68, mainBarH + bandGap + msBandH + 24);
                const toolRowHeight = Math.max(58, agent.toolTrackCount * BAR_TRACK_H + 20);

                return (
                  <div key={agent.id}>
                    {/* Agent Main Row */}
                    <div
                      className="flex border-b"
                      style={{
                        borderColor: "var(--border-hairline)",
                        background: "var(--bg-canvas)",
                      }}
                    >
                      {/* Sticky Agent Header Cell */}
                      <div
                        className="sticky left-0 z-10 shrink-0 px-3 py-3 border-r flex flex-col justify-center gap-1.5"
                        style={{
                          width: `${LEFT_COL_PX}px`,
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-surface)",
                          boxShadow: "4px 0 8px -4px rgba(0,0,0,0.08)",
                        }}
                      >
                        <div className="flex items-center gap-1.5 min-w-0">
                          {agent.toolCount > 0 ? (
                            <button
                              type="button"
                              onClick={() => toggleAgentTools(agent.id)}
                              className="p-0.5 rounded hover:opacity-80 shrink-0"
                              style={{ color: "var(--text-secondary)" }}
                              title={isToolsCollapsed ? "展开该 Agent 的 Tools 调用" : "折叠该 Agent 的 Tools 调用"}
                            >
                              {isToolsCollapsed ? (
                                <ChevronRight className="w-4 h-4" />
                              ) : (
                                <ChevronDown className="w-4 h-4" />
                              )}
                            </button>
                          ) : (
                            <span className="w-5 shrink-0" />
                          )}
                          <span
                            className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded shrink-0"
                            style={{
                              background:
                                agent.status === "running"
                                  ? "rgba(59, 130, 246, 0.14)"
                                  : agent.status === "waiting"
                                    ? "rgba(217, 119, 6, 0.14)"
                                    : "rgba(16, 185, 129, 0.14)",
                              color:
                                agent.status === "running"
                                  ? "#2563eb"
                                  : agent.status === "waiting"
                                    ? "#b45309"
                                    : "#047857",
                            }}
                          >
                            {agent.badge}
                          </span>
                          <span
                            className="text-[12px] font-semibold truncate"
                            style={{ color: "var(--text-primary)" }}
                            title={agent.agentName}
                          >
                            {agent.agentName}
                          </span>
                        </div>

                        <div className="flex items-center gap-1.5 pl-6 flex-wrap">
                          {agent.intentCount > 0 && (
                            <span
                              className="text-[10.5px] font-mono"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {agent.concludedCount}/{agent.intentCount} 意图
                            </span>
                          )}
                          {agent.toolCount > 0 && (
                            <button
                              type="button"
                              onClick={() => toggleAgentTools(agent.id)}
                              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10px] font-mono transition-colors hover:opacity-85"
                              style={{
                                background: isToolsCollapsed
                                  ? "rgba(139, 92, 246, 0.12)"
                                  : "var(--bg-subtle)",
                                color: isToolsCollapsed ? "#6d28d9" : "var(--text-secondary)",
                              }}
                            >
                              <Wrench className="w-2.5 h-2.5" />
                              <span>
                                {agent.toolCount} Tools {isToolsCollapsed ? "▸ 已折叠" : "▾"}
                              </span>
                            </button>
                          )}
                          {agent.waitingOn && (
                            <span
                              className="inline-flex items-center gap-1 text-[10px] font-mono px-1.5 py-0.5 rounded"
                              style={{
                                background: "rgba(217, 119, 6, 0.14)",
                                color: "#b45309",
                              }}
                            >
                              <AlertTriangle className="w-2.5 h-2.5" />
                              等待 {agent.waitingOn}
                            </span>
                          )}
                        </div>
                      </div>

                      {/* Agent Main Timeline Track */}
                      <div
                        className="relative shrink-0"
                        style={{
                          width: `${trackWidthPx}px`,
                          height: `${mainRowHeight}px`,
                        }}
                      >
                        {ticks.map((tick, idx) => (
                          <div
                            key={idx}
                            className="absolute top-0 bottom-0 w-px pointer-events-none"
                            style={{
                              left: `${tick.leftPx}px`,
                              background: "var(--border-hairline)",
                              opacity: 0.5,
                            }}
                          />
                        ))}
                        {nowLeftPx !== null && (
                          <div
                            className="absolute top-0 bottom-0 w-0.5 pointer-events-none z-[5]"
                            style={{ left: `${nowLeftPx}px`, background: "#2563eb", opacity: 0.65 }}
                          />
                        )}
                        {agent.mainBars.map((bar) =>
                          renderBarButton(bar, 12 + bar.track * BAR_TRACK_H),
                        )}
                        {agent.milestones.map((ms) =>
                          renderMilestonePill(
                            ms,
                            12 + mainBarH + bandGap + ms.track * MS_TRACK_H,
                          ),
                        )}
                      </div>
                    </div>

                    {/* Collapsible Child Sub-Row: Agent Tools Calls */}
                    {agent.toolCount > 0 && !isToolsCollapsed && (
                      <div
                        className="flex border-b"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "rgba(139, 92, 246, 0.025)",
                        }}
                      >
                        {/* Sticky Indented Tools Sub-Label */}
                        <div
                          className="sticky left-0 z-10 shrink-0 pl-8 pr-3 py-2.5 border-r flex flex-col justify-center gap-0.5"
                          style={{
                            width: `${LEFT_COL_PX}px`,
                            borderColor: "var(--border-hairline)",
                            background: "var(--bg-subtle)",
                            boxShadow: "4px 0 8px -4px rgba(0,0,0,0.08)",
                          }}
                        >
                          <div className="flex items-center gap-1.5 text-[11.5px] font-medium" style={{ color: "var(--text-secondary)" }}>
                            <Wrench className="w-3 h-3 shrink-0 text-violet-600" />
                            <span>Tools 调用轨</span>
                            <span
                              className="ml-auto font-mono text-[10px] px-1.5 py-0.5 rounded"
                              style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
                            >
                              {agent.toolCount}
                            </span>
                          </div>
                          <div className="text-[10px] font-mono flex items-center gap-2" style={{ color: "var(--text-muted)" }}>
                            <span>{agent.toolTrackCount} 并发轨</span>
                            {agent.errorToolCount > 0 && (
                              <span className="text-red-600">{agent.errorToolCount} 报错</span>
                            )}
                            {agent.hasFlagTool && (
                              <span className="text-amber-700">含 Flag 上报</span>
                            )}
                          </div>
                        </div>

                        {/* Tools Timeline Track */}
                        <div
                          className="relative shrink-0"
                          style={{
                            width: `${trackWidthPx}px`,
                            height: `${toolRowHeight}px`,
                          }}
                        >
                          {ticks.map((tick, idx) => (
                            <div
                              key={idx}
                              className="absolute top-0 bottom-0 w-px pointer-events-none"
                              style={{
                                left: `${tick.leftPx}px`,
                                background: "var(--border-hairline)",
                                opacity: 0.45,
                              }}
                            />
                          ))}
                          {nowLeftPx !== null && (
                            <div
                              className="absolute top-0 bottom-0 w-0.5 pointer-events-none z-[5]"
                              style={{ left: `${nowLeftPx}px`, background: "#2563eb", opacity: 0.65 }}
                            />
                          )}
                          {agent.toolBars.map((bar) =>
                            renderBarButton(bar, 10 + bar.track * BAR_TRACK_H),
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>

        {/* Right Slide-in Inspector */}
        {(selectedBar || selectedMilestone) && (
          <aside
            className="w-80 lg:w-96 border-l flex flex-col shrink-0 overflow-hidden"
            style={{
              background: "var(--bg-surface)",
              borderColor: "var(--border-hairline)",
            }}
          >
            <div
              className="px-3.5 py-2.5 border-b flex items-center justify-between gap-2 shrink-0"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span className="text-[12px] font-semibold truncate">
                {selectedBar
                  ? selectedBar.kind === "tool"
                    ? `工具调用 · ${selectedBar.tool?.name}`
                    : `子任务 · ${selectedBar.intent?.id}`
                  : `里程碑 · ${selectedMilestone?.label}`}
              </span>
              <button
                type="button"
                onClick={() => setSelection(null)}
                className="bui-icon-btn w-6 h-6 flex items-center justify-center"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto thin-scroll p-3.5 space-y-3 text-[12px]">
              {selectedBar && (
                <>
                  <div className="flex items-center justify-between gap-2 flex-wrap">
                    <div className="flex items-center gap-1.5">
                      <span
                        className="px-2 py-0.5 rounded-full text-[11px] font-medium"
                        style={{
                          background: barColors(selectedBar).bg,
                          color: barColors(selectedBar).text,
                        }}
                      >
                        {barColors(selectedBar).badge}
                      </span>
                      {selectedBar.estimated && (
                        <span
                          className="px-1.5 py-0.5 rounded text-[10px] font-mono"
                          style={{
                            background: "var(--bg-subtle)",
                            color: "var(--text-muted)",
                          }}
                          title="历史会话无工具级时间戳，按消息窗口估算"
                        >
                          估算耗时
                        </span>
                      )}
                    </div>
                    <span
                      className="font-mono text-[11px]"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {formatOffset(selectedBar.startMs - tMin)} →{" "}
                      {formatOffset(selectedBar.endMs - tMin)} (
                      {formatDuration(selectedBar.endMs - selectedBar.startMs)})
                    </span>
                  </div>

                  {(!selectedBar.tool || !selectedBar.tool.argsJson) && (
                    <div
                      className="rounded-xl border p-2.5 leading-relaxed whitespace-pre-wrap break-words"
                      style={{
                        background: "var(--bg-subtle)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-primary)",
                      }}
                    >
                      {selectedBar.intent?.description || selectedBar.tool?.summary || selectedBar.label}
                    </div>
                  )}

                  {selectedBar.intent && (
                    <div className="space-y-1.5 text-[11.5px]">
                      {selectedBar.intent.worker && (
                        <div style={{ color: "var(--text-secondary)" }}>
                          执行 Agent：<code className="font-mono">{selectedBar.intent.worker}</code>
                        </div>
                      )}
                      {selectedBar.intent.waitingOn && (
                        <div style={{ color: "#b45309" }}>
                          等待阻塞：<code className="font-mono">{selectedBar.intent.waitingOn}</code>
                        </div>
                      )}
                      {selectedBar.intent.from.length > 0 && (
                        <div style={{ color: "var(--text-secondary)" }}>
                          依赖事实：{selectedBar.intent.from.join(", ")}
                        </div>
                      )}
                      {selectedBar.intent.conclusionNote && (
                        <div
                          className="rounded-lg p-2 border"
                          style={{
                            background: "rgba(16, 185, 129, 0.08)",
                            borderColor: "rgba(16, 185, 129, 0.25)",
                          }}
                        >
                          <div className="font-medium text-emerald-700 mb-0.5">收敛结论</div>
                          <div className="whitespace-pre-wrap">
                            {selectedBar.intent.conclusionNote}
                          </div>
                        </div>
                      )}
                      {(selectedBar.linkedFacts?.length ?? 0) > 0 && (
                        <div className="space-y-1 pt-1">
                          <div className="font-medium" style={{ color: "var(--text-secondary)" }}>
                            产出事实 ({selectedBar.linkedFacts!.length})
                          </div>
                          {selectedBar.linkedFacts!.map((f) => (
                            <div
                              key={f.key}
                              className="rounded-lg border p-2 text-[11px]"
                              style={{ borderColor: "var(--border-hairline)" }}
                            >
                              <span className="font-mono font-semibold text-emerald-700 mr-1.5">
                                {f.key}
                              </span>
                              <span>{f.val}</span>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  )}

                  {selectedBar.tool && (
                    <ToolPayloadViewer
                      toolName={selectedBar.tool.name}
                      argsJson={selectedBar.tool.argsJson}
                      output={selectedBar.tool.output}
                      artifactPath={selectedBar.tool.artifactPath}
                    />
                  )}

                  {selectedBar.dagNodeId && (
                    <button
                      type="button"
                      onClick={() => onInspectInDag(selectedBar.dagNodeId!)}
                      className="w-full h-8 rounded-lg border text-[11.5px] font-medium flex items-center justify-center gap-1.5 transition-colors hover:opacity-85"
                      style={{
                        background: "var(--bg-subtle)",
                        borderColor: "var(--border-strong)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <Crosshair className="w-3.5 h-3.5" />
                      <span>在黑板图谱中定位</span>
                    </button>
                  )}
                </>
              )}

              {selectedMilestone && (
                <>
                  <div
                    className="flex items-center justify-between text-[11px] font-mono"
                    style={{ color: "var(--text-muted)" }}
                  >
                    <span>时间点 {formatClock(selectedMilestone.atMs)}</span>
                    <span>{formatOffset(selectedMilestone.atMs - tMin)}</span>
                  </div>
                  <div
                    className="rounded-xl border p-2.5 leading-relaxed whitespace-pre-wrap break-all font-mono text-[11.5px]"
                    style={{
                      background: "var(--bg-subtle)",
                      borderColor: "var(--border-hairline)",
                      color: "var(--text-primary)",
                    }}
                  >
                    {selectedMilestone.detail}
                  </div>
                  {selectedMilestone.dagNodeId && (
                    <button
                      type="button"
                      onClick={() => onInspectInDag(selectedMilestone.dagNodeId!)}
                      className="w-full h-8 rounded-lg border text-[11.5px] font-medium flex items-center justify-center gap-1.5 transition-colors hover:opacity-85"
                      style={{
                        background: "var(--bg-subtle)",
                        borderColor: "var(--border-strong)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <Crosshair className="w-3.5 h-3.5" />
                      <span>在黑板图谱中定位</span>
                    </button>
                  )}
                </>
              )}
            </div>
          </aside>
        )}
      </div>
    </div>
  );
}
