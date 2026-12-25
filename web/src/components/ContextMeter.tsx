import { useMemo } from "react";
import { Popover } from "@base-ui/react/popover";
import { useWorkbenchStore } from "../store/workbenchStore";
import type { RuntimeConfigView, WorkbenchSession } from "../types/protocol";

const DEFAULT_MAX_TOKENS = 128_000;

interface BreakdownBucket {
  id: string;
  label: string;
  tokens: number;
  color: string;
}

function formatCompactTokens(tokens: number): string {
  if (tokens < 1000) return `${tokens}`;
  if (tokens >= 1_000_000 && tokens % 1_000_000 === 0) {
    return `${tokens / 1_000_000}M`;
  }
  if (tokens >= 1_048_576 && tokens % 1_048_576 === 0) {
    return `${tokens / 1_048_576}M`;
  }
  if (tokens >= 1_000_000) {
    return `${(tokens / 1_000_000).toFixed(2).replace(/\.?0+$/, "")}M`;
  }
  if (tokens >= 1_000 && tokens % 1_000 === 0) {
    return `${tokens / 1_000}K`;
  }
  if (tokens >= 1024 && tokens % 1024 === 0) {
    return `${tokens / 1024}K`;
  }
  const k = tokens / 1000;
  return k >= 100 ? `${Math.round(k)}K` : `${k.toFixed(1).replace(/\.0$/, "")}K`;
}

function resolveActiveContextWindow(runtimeConfig?: RuntimeConfigView | null): {
  maxTokens: number;
  modelLabel?: string;
} {
  if (!runtimeConfig || runtimeConfig.providers.length === 0) {
    return { maxTokens: DEFAULT_MAX_TOKENS };
  }
  const provider =
    runtimeConfig.providers.find((p) => p.name === runtimeConfig.defaultProvider) ??
    runtimeConfig.providers.find((p) => p.isDefault) ??
    runtimeConfig.providers[0];
  const activeModel =
    runtimeConfig.activeModel || provider?.defaultModel || provider?.models[0] || "";
  const configured = activeModel ? provider?.modelLimits?.[activeModel]?.contextWindow : undefined;
  const maxTokens =
    typeof configured === "number" && Number.isFinite(configured) && configured > 0
      ? configured
      : DEFAULT_MAX_TOKENS;
  return { maxTokens, modelLabel: activeModel || undefined };
}

function computeContextBreakdown(session: WorkbenchSession | undefined, maxTokens: number) {
  if (!session) {
    return {
      totalTokens: 0,
      maxTokens,
      pct: 0,
      buckets: [] as BreakdownBucket[],
    };
  }

  let dialogueChars = 0;
  let reasoningChars = 0;
  let toolChars = 0;

  for (const msg of session.messages) {
    dialogueChars += msg.text.length;
    if (msg.reasoning) {
      reasoningChars += msg.reasoning.length;
    }
    for (const t of msg.tools ?? []) {
      toolChars += t.summary.length + (t.argsJson?.length ?? 0) + (t.output?.length ?? 0);
    }
  }

  let boardChars = 0;
  if (session.board.facts.length > 0) {
    for (const f of session.board.facts) {
      boardChars += f.key.length + f.val.length;
    }
  }

  const dialogueTokens = Math.round(dialogueChars / 4);
  const reasoningTokens = Math.round(reasoningChars / 4);
  const toolTokens = Math.round(toolChars / 4);
  const boardTokens = Math.round(boardChars / 4);

  const computedTotal = dialogueTokens + reasoningTokens + toolTokens + boardTokens;
  const rawPct =
    computedTotal > 0
      ? Math.min(100, (computedTotal / maxTokens) * 100)
      : Math.min(100, session.contextPct ?? 0);

  const buckets: BreakdownBucket[] = [
    { id: "dialogue", label: "对话消息", tokens: dialogueTokens, color: "#3b82f6" },
    { id: "reasoning", label: "思考过程", tokens: reasoningTokens, color: "#8b5cf6" },
    { id: "tools", label: "工具调用与输出", tokens: toolTokens, color: "#f59e0b" },
  ];
  if (session.board.facts.length > 0) {
    buckets.push({ id: "board", label: "黑板事实", tokens: boardTokens, color: "#10b981" });
  }

  return {
    totalTokens: computedTotal,
    maxTokens,
    pct: rawPct,
    buckets,
  };
}

interface ContextMeterProps {
  session?: WorkbenchSession;
  compact?: boolean;
  side?: "top" | "bottom";
}

export function ContextMeter({
  session,
  compact = false,
  side = "top",
}: ContextMeterProps) {
  const runtimeConfig = useWorkbenchStore((s) => s.runtimeConfig);
  const { maxTokens: activeMaxTokens, modelLabel } = useMemo(
    () => resolveActiveContextWindow(runtimeConfig),
    [runtimeConfig],
  );
  const { totalTokens, maxTokens, pct, buckets } = useMemo(
    () => computeContextBreakdown(session, activeMaxTokens),
    [session, activeMaxTokens],
  );

  const displayPct = pct > 0 && pct < 1 ? pct.toFixed(1) : `${Math.round(pct)}`;
  const remainingTokens = Math.max(0, maxTokens - totalTokens);

  const ringColor =
    pct >= 80 ? "#dc2626" : pct >= 60 ? "#d97706" : "var(--text-secondary)";

  const radius = 6;
  const circumference = 2 * Math.PI * radius;
  const clampedPct = Math.max(0, Math.min(100, pct));
  const strokeDashoffset = circumference * (1 - clampedPct / 100);

  return (
    <Popover.Root>
      <Popover.Trigger
        className={`inline-flex items-center gap-1.5 rounded-full transition-colors hover:bg-black/5 dark:hover:bg-white/10 outline-none ${
          compact ? "px-1.5 py-0.5 text-[10.5px]" : "px-2 py-1 text-[11.5px]"
        }`}
        style={{ color: pct >= 80 ? "#dc2626" : pct >= 60 ? "#b45309" : "var(--text-muted)" }}
        title={`上下文占用 ${displayPct}% (${formatCompactTokens(totalTokens)} / ${formatCompactTokens(maxTokens)})，点击查看明细`}
        aria-label={`上下文占用 ${displayPct}%`}
      >
        <svg
          width={16}
          height={16}
          viewBox="0 0 16 16"
          className="shrink-0 -rotate-90"
          aria-hidden="true"
        >
          <circle
            cx={8}
            cy={8}
            r={radius}
            fill="none"
            stroke="currentColor"
            strokeOpacity={0.2}
            strokeWidth={2}
          />
          <circle
            cx={8}
            cy={8}
            r={radius}
            fill="none"
            stroke={ringColor}
            strokeWidth={2}
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={strokeDashoffset}
            style={{ transition: "stroke-dashoffset 240ms ease, stroke 200ms ease" }}
          />
        </svg>
        <span className="font-mono tabular-nums">{displayPct}%</span>
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Positioner side={side} align="end" sideOffset={8} className="z-50">
          <Popover.Popup
            className="popover-surface w-[280px] rounded-xl border p-3.5 space-y-3 outline-none transition-all duration-150 data-[starting-style]:opacity-0 data-[starting-style]:scale-95"
            style={{
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            {/* Header */}
            <div className="flex items-baseline justify-between gap-2">
              <div className="min-w-0 flex items-baseline gap-1.5">
                <span
                  className="text-[12px] font-semibold shrink-0"
                  style={{ color: "var(--text-primary)" }}
                >
                  上下文窗口
                </span>
                {modelLabel && (
                  <span
                    className="text-[10px] font-mono truncate"
                    style={{ color: "var(--text-muted)" }}
                    title={modelLabel}
                  >
                    {modelLabel}
                  </span>
                )}
              </div>
              <div className="flex items-baseline gap-1.5 font-mono">
                <span
                  className="text-[12px] font-semibold tabular-nums"
                  style={{ color: pct >= 80 ? "#dc2626" : "var(--text-primary)" }}
                >
                  {displayPct}%
                </span>
                <span className="text-[10.5px]" style={{ color: "var(--text-muted)" }}>
                  {formatCompactTokens(totalTokens)} / {formatCompactTokens(maxTokens)}
                </span>
              </div>
            </div>

            {/* Segmented usage bar */}
            <div
              className="h-2 w-full rounded-full overflow-hidden flex gap-[1px]"
              style={{ background: "var(--bg-subtle)" }}
            >
              {buckets.map((b) => {
                const segPct = (b.tokens / maxTokens) * 100;
                if (segPct <= 0) return null;
                return (
                  <div
                    key={b.id}
                    style={{
                      width: `${Math.max(segPct, 1.2)}%`,
                      background: b.color,
                    }}
                    title={`${b.label}: ${formatCompactTokens(b.tokens)} tokens`}
                  />
                );
              })}
            </div>

            {/* Breakdown rows */}
            <div className="space-y-1.5">
              {buckets.map((b) => {
                const share =
                  maxTokens > 0 ? ((b.tokens / maxTokens) * 100).toFixed(1) : "0.0";
                return (
                  <div
                    key={b.id}
                    className="flex items-center justify-between gap-2 text-[11.5px]"
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className="w-2 h-2 rounded-full shrink-0"
                        style={{ background: b.color }}
                      />
                      <span className="truncate" style={{ color: "var(--text-secondary)" }}>
                        {b.label}
                      </span>
                    </div>
                    <div className="flex items-center gap-2 font-mono text-[11px] shrink-0 tabular-nums">
                      <span style={{ color: "var(--text-primary)" }}>
                        {formatCompactTokens(b.tokens)}
                      </span>
                      <span
                        className="w-10 text-right"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {share}%
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Footer */}
            <div
              className="pt-2 border-t flex items-center justify-between gap-2 text-[10.5px]"
              style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
            >
              <span className="font-mono">剩余 ~{formatCompactTokens(remainingTokens)}</span>
              <span>
                {pct >= 80
                  ? "接近上限，建议新开会话"
                  : pct >= 60
                    ? "占用偏高，注意精简输出"
                    : "按字符实时估算"}
              </span>
            </div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
