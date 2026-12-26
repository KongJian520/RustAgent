import { useEffect, useRef } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Flag,
  RotateCcw,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import type { CandidateFlagItem } from "../../types";

interface FloatingFlagPillProps {
  sorted: CandidateFlagItem[];
  pendingCount: number;
  verifiedCount: number;
  rejectedCount: number;
  busyId: string | null;
  copiedId: string | null;
  rejectingId: string | null;
  rejectNote: string;
  expanded: boolean;
  openHistoryIds: Set<string>;
  onSetExpanded: (next: boolean | ((prev: boolean) => boolean)) => void;
  onSetRejectingId: (id: string | null) => void;
  onSetRejectNote: (note: string) => void;
  onToggleHistory: (id: string) => void;
  onCopy: (flag: CandidateFlagItem) => void;
  onVerify: (flagId: string, continueSolving: boolean) => void;
  onReject: (flagId: string) => void;
}

export function FloatingFlagPill({
  sorted,
  pendingCount,
  verifiedCount,
  rejectedCount,
  busyId,
  copiedId,
  rejectingId,
  rejectNote,
  expanded,
  openHistoryIds,
  onSetExpanded,
  onSetRejectingId,
  onSetRejectNote,
  onToggleHistory,
  onCopy,
  onVerify,
  onReject,
}: FloatingFlagPillProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!expanded) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        onSetExpanded(false);
        onSetRejectingId(null);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    return () => window.removeEventListener("mousedown", handlePointerDown);
  }, [expanded, onSetExpanded, onSetRejectingId]);

  const singlePending =
    pendingCount === 1 ? sorted.find((f) => f.status === "pending") ?? null : null;
  const summaryParts: string[] = [];
  if (pendingCount > 0) summaryParts.push(`${pendingCount} 待核验`);
  if (verifiedCount > 0) summaryParts.push(`${verifiedCount} 已确认`);
  if (rejectedCount > 0) summaryParts.push(`${rejectedCount} 已打回`);

  return (
    <div
      ref={containerRef}
      className="pointer-events-none absolute top-3 left-1/2 -translate-x-1/2 z-20 flex flex-col items-center gap-2 max-w-[calc(100%-24px)]"
    >
      {singlePending && !expanded ? (
        <div
          className="pointer-events-auto inline-flex flex-wrap items-center gap-2 px-3 py-1.5 rounded-full border text-xs max-w-full"
          style={{
            background: "color-mix(in srgb, var(--bg-surface) 92%, transparent)",
            backdropFilter: "blur(14px)",
            WebkitBackdropFilter: "blur(14px)",
            borderColor: "rgba(217, 119, 6, 0.45)",
            boxShadow: "var(--shadow-popover)",
          }}
        >
          <span
            className="w-2 h-2 rounded-full shrink-0 animate-pulse"
            style={{ background: "var(--status-wait)" }}
          />
          <code
            className="font-mono text-[12px] font-semibold truncate max-w-[220px] sm:max-w-[340px] select-all"
            style={{ color: "var(--text-primary)" }}
            title={singlePending.value}
          >
            {singlePending.value}
          </code>
          <button
            type="button"
            onClick={() => onCopy(singlePending)}
            className="h-6 px-2 rounded-full text-[11px] flex items-center gap-1 border hover:opacity-85 transition-opacity shrink-0"
            style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
            title="复制 Flag"
          >
            {copiedId === singlePending.id ? (
              <Check className="w-3 h-3" />
            ) : (
              <Copy className="w-3 h-3" />
            )}
            <span>{copiedId === singlePending.id ? "已复制" : "复制"}</span>
          </button>
          <button
            type="button"
            disabled={busyId === singlePending.id}
            onClick={() => {
              onSetRejectingId(singlePending.id);
              onSetExpanded(true);
            }}
            className="h-6 px-2 rounded-full text-[11px] font-medium hover:opacity-85 transition-opacity disabled:opacity-40 shrink-0"
            style={{ background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }}
            title="打回给 AI 重试"
          >
            打回
          </button>
          <button
            type="button"
            disabled={busyId === singlePending.id}
            onClick={() => onVerify(singlePending.id, true)}
            className="h-6 px-2 rounded-full text-[11px] font-medium hover:opacity-85 transition-opacity disabled:opacity-40 shrink-0"
            style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
            title="确认该 Flag 正确并继续运行"
          >
            确认
          </button>
          <button
            type="button"
            onClick={() => onSetExpanded(true)}
            className="h-6 px-1.5 rounded-full text-[11px] hover:opacity-85 transition-opacity shrink-0"
            style={{ color: "var(--text-muted)" }}
          >
            详情
          </button>
        </div>
      ) : (
        <button
          type="button"
          onClick={() => onSetExpanded((prev) => !prev)}
          className="pointer-events-auto inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border text-[11.5px] font-medium transition-colors"
          style={{
            background: "color-mix(in srgb, var(--bg-surface) 92%, transparent)",
            backdropFilter: "blur(14px)",
            WebkitBackdropFilter: "blur(14px)",
            borderColor: pendingCount > 0 ? "rgba(217, 119, 6, 0.48)" : "var(--border-strong)",
            boxShadow: "var(--shadow-popover)",
            color: pendingCount > 0 ? "var(--text-primary)" : "var(--text-muted)",
          }}
        >
          <span
            className={`w-2 h-2 rounded-full shrink-0 ${pendingCount > 0 ? "animate-pulse" : ""}`}
            style={{
              background:
                pendingCount > 0
                  ? "var(--status-wait)"
                  : verifiedCount > 0
                    ? "var(--status-run)"
                    : "var(--text-muted)",
              opacity: pendingCount > 0 || verifiedCount > 0 ? 1 : 0.55,
            }}
          />
          <span style={{ color: "var(--text-primary)" }}>Flag</span>
          <span>{summaryParts.join(" · ")}</span>
          {expanded ? (
            <ChevronDown className="w-3.5 h-3.5 opacity-70" />
          ) : (
            <ChevronRight className="w-3.5 h-3.5 opacity-70" />
          )}
        </button>
      )}

      {expanded && (
        <div
          className="pointer-events-auto w-[min(460px,calc(100vw-32px))] max-h-[min(56vh,380px)] rounded-2xl border p-3 flex flex-col gap-2"
          style={{
            background: "color-mix(in srgb, var(--bg-canvas) 95%, transparent)",
            backdropFilter: "blur(18px)",
            WebkitBackdropFilter: "blur(18px)",
            borderColor: "var(--border-strong)",
            boxShadow:
              "0 20px 44px -12px rgba(15, 23, 42, 0.2), 0 4px 14px -4px rgba(15, 23, 42, 0.08)",
          }}
        >
          <div className="flex items-center justify-between gap-2 text-[11.5px] shrink-0">
            <div
              className="flex items-center gap-1.5 font-medium"
              style={{ color: "var(--text-primary)" }}
            >
              <Flag
                className="w-3.5 h-3.5"
                style={{ color: pendingCount > 0 ? "var(--status-wait)" : "var(--status-run)" }}
              />
              <span>候选 Flag 人工核验</span>
              {pendingCount > 0 && (
                <span
                  className="px-1.5 py-0.5 rounded-full text-[10.5px] font-mono"
                  style={{ background: "rgba(217, 119, 6, 0.16)", color: "#b45309" }}
                >
                  {pendingCount} 待确认
                </span>
              )}
            </div>
            <button
              type="button"
              onClick={() => {
                onSetExpanded(false);
                onSetRejectingId(null);
              }}
              className="px-2 py-0.5 rounded-md text-[11px] hover:opacity-80"
              style={{ color: "var(--text-muted)", background: "var(--bg-subtle)" }}
            >
              收起
            </button>
          </div>

          <div className="space-y-1.5 overflow-y-auto thin-scroll pr-0.5">
            {sorted.map((flag) => {
              const isBusy = busyId === flag.id;
              const isRejecting = rejectingId === flag.id;
              if (flag.status !== "pending") {
                const isOpen = openHistoryIds.has(flag.id);
                return (
                  <div
                    key={flag.id}
                    className="rounded-xl border px-2.5 py-1.5"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor:
                        flag.status === "verified"
                          ? "rgba(16, 185, 129, 0.3)"
                          : "rgba(220, 38, 38, 0.22)",
                    }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <button
                        type="button"
                        onClick={() => onToggleHistory(flag.id)}
                        className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                      >
                        {flag.status === "verified" ? (
                          <CheckCircle2
                            className="w-3.5 h-3.5 shrink-0"
                            style={{ color: "var(--status-run)" }}
                          />
                        ) : (
                          <XCircle className="w-3.5 h-3.5 shrink-0" style={{ color: "#dc2626" }} />
                        )}
                        <code
                          className={`font-mono text-[12px] font-medium truncate ${
                            flag.status === "rejected" ? "line-through opacity-65" : ""
                          }`}
                          style={{ color: "var(--text-primary)" }}
                          title={flag.value}
                        >
                          {flag.value}
                        </code>
                      </button>
                      <div className="flex items-center gap-1.5 shrink-0">
                        <button
                          type="button"
                          onClick={() => onCopy(flag)}
                          className="bui-icon-btn h-6 px-1.5 text-[10.5px] flex items-center gap-1 border"
                          style={{ borderColor: "var(--border-hairline)" }}
                          title="复制 Flag"
                        >
                          {copiedId === flag.id ? (
                            <Check className="w-3 h-3" />
                          ) : (
                            <Copy className="w-3 h-3" />
                          )}
                        </button>
                        <span
                          className="px-1.5 py-0.5 rounded text-[10.5px] font-medium"
                          style={
                            flag.status === "verified"
                              ? { background: "rgba(16, 185, 129, 0.14)", color: "#047857" }
                              : { background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }
                          }
                        >
                          {flag.status === "verified" ? "已确认" : "已打回"}
                        </span>
                      </div>
                    </div>
                    {isOpen && (flag.note || flag.source) && (
                      <div
                        className="mt-1.5 pt-1.5 border-t space-y-1 text-[11px]"
                        style={{
                          borderColor: "var(--border-hairline)",
                          color: "var(--text-muted)",
                        }}
                      >
                        {flag.note && <div className="break-words">{flag.note}</div>}
                        {flag.source && (
                          <span
                            className="inline-block font-mono text-[10.5px] px-1.5 py-0.5 rounded max-w-full truncate"
                            style={{ background: "var(--bg-subtle)" }}
                            title={flag.source}
                          >
                            {flag.source}
                          </span>
                        )}
                      </div>
                    )}
                  </div>
                );
              }

              return (
                <div
                  key={flag.id}
                  className="rounded-xl border px-3 py-2 space-y-1.5"
                  style={{
                    background: "var(--bg-surface)",
                    borderColor: "rgba(217, 119, 6, 0.38)",
                  }}
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex items-start gap-1.5 min-w-0 flex-1 pt-0.5">
                      <ShieldCheck
                        className="w-3.5 h-3.5 shrink-0 mt-0.5"
                        style={{ color: "var(--status-wait)" }}
                      />
                      <code
                        className="font-mono text-[12.5px] font-semibold break-all select-all leading-snug"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {flag.value}
                      </code>
                    </div>
                    <button
                      type="button"
                      onClick={() => onCopy(flag)}
                      className="bui-icon-btn h-6 px-2 text-[10.5px] flex items-center gap-1 border shrink-0"
                      style={{ borderColor: "var(--border-hairline)" }}
                      title="复制 Flag"
                    >
                      {copiedId === flag.id ? (
                        <Check className="w-3 h-3" />
                      ) : (
                        <Copy className="w-3 h-3" />
                      )}
                      <span>{copiedId === flag.id ? "已复制" : "复制"}</span>
                    </button>
                  </div>

                  {flag.note && (
                    <div
                      className="text-[11px] leading-relaxed pl-5 break-words"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {flag.note}
                    </div>
                  )}

                  <div
                    className="flex items-center justify-between gap-2 flex-wrap pt-1.5 border-t"
                    style={{ borderColor: "var(--border-hairline)" }}
                  >
                    <span
                      className="font-mono text-[10px] px-1.5 py-0.5 rounded max-w-[160px] truncate"
                      style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                      title={flag.source}
                    >
                      {flag.source}
                    </span>
                    <div className="flex items-center gap-1.5 shrink-0 ml-auto">
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => onSetRejectingId(isRejecting ? null : flag.id)}
                        className="h-6 px-2 rounded-lg text-[11px] font-medium flex items-center gap-1 border disabled:opacity-40"
                        style={{
                          borderColor: "rgba(220, 38, 38, 0.35)",
                          background: "rgba(220, 38, 38, 0.08)",
                          color: "#dc2626",
                        }}
                      >
                        <RotateCcw className="w-3 h-3" />
                        <span>打回</span>
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => onVerify(flag.id, true)}
                        className="h-6 px-2 rounded-lg text-[11px] font-medium flex items-center gap-1 disabled:opacity-40"
                        style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
                      >
                        <CheckCircle2 className="w-3 h-3" />
                        <span>确认并继续</span>
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => onVerify(flag.id, false)}
                        className="h-6 px-2.5 rounded-lg text-[11px] font-medium flex items-center gap-1 disabled:opacity-40"
                        style={{
                          background: "var(--accent-solid)",
                          color: "var(--accent-solid-text)",
                        }}
                      >
                        <Check className="w-3 h-3" />
                        <span>完结</span>
                      </button>
                    </div>
                  </div>

                  {isRejecting && (
                    <div className="flex items-center gap-1.5 pt-1">
                      <input
                        type="text"
                        value={rejectNote}
                        onChange={(e) => onSetRejectNote(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            onReject(flag.id);
                          }
                        }}
                        placeholder="可选：说明打回原因…"
                        className="flex-1 h-6 px-2 rounded-lg border bg-transparent outline-none text-[11px]"
                        style={{ borderColor: "var(--border-strong)" }}
                        autoFocus
                      />
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => onReject(flag.id)}
                        className="h-6 px-2.5 rounded-lg text-[11px] font-medium text-white bg-red-600 hover:bg-red-700 disabled:opacity-40"
                      >
                        {isBusy ? "提交中…" : "确认打回"}
                      </button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
