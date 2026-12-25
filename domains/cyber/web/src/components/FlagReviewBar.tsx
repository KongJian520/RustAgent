import { useEffect, useRef, useState } from "react";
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
import { reviewFlag } from "../api";
import type { CandidateFlagItem } from "../types";

interface FlagReviewBarProps {
  flags: CandidateFlagItem[];
  compact?: boolean;
  floating?: boolean;
}

export function FlagReviewBar({ flags, compact = false, floating = false }: FlagReviewBarProps) {
  const [busyId, setBusyId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [rejectingId, setRejectingId] = useState<string | null>(null);
  const [rejectNote, setRejectNote] = useState("");
  const [expanded, setExpanded] = useState(false);
  const [openHistoryIds, setOpenHistoryIds] = useState<Set<string>>(() => new Set());
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!floating || !expanded) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setExpanded(false);
        setRejectingId(null);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    return () => window.removeEventListener("mousedown", handlePointerDown);
  }, [floating, expanded]);

  if (!flags.length) return null;

  const sorted = [...flags].sort((a, b) => {
    const rank = (s: CandidateFlagItem["status"]) => (s === "pending" ? 0 : s === "verified" ? 1 : 2);
    if (rank(a.status) !== rank(b.status)) return rank(a.status) - rank(b.status);
    return b.detectedAtMs - a.detectedAtMs;
  });

  const pendingCount = flags.filter((f) => f.status === "pending").length;
  const verifiedCount = flags.filter((f) => f.status === "verified").length;
  const rejectedCount = flags.filter((f) => f.status === "rejected").length;

  const toggleHistory = (id: string) => {
    setOpenHistoryIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleCopy = async (flag: CandidateFlagItem) => {
    try {
      await navigator.clipboard.writeText(flag.value);
      setCopiedId(flag.id);
      setTimeout(() => setCopiedId(null), 1400);
    } catch {
      // Clipboard may be unavailable
    }
  };

  const handleVerify = async (flagId: string, continueSolving: boolean) => {
    setBusyId(flagId);
    await reviewFlag(flagId, "verify", { continueSolving });
    setBusyId(null);
  };

  const handleReject = async (flagId: string) => {
    setBusyId(flagId);
    await reviewFlag(flagId, "reject", { note: rejectNote.trim() || undefined });
    setBusyId(null);
    setRejectingId(null);
    setRejectNote("");
  };

  if (floating) {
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
              onClick={() => void handleCopy(singlePending)}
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
                setRejectingId(singlePending.id);
                setExpanded(true);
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
              onClick={() => void handleVerify(singlePending.id, true)}
              className="h-6 px-2 rounded-full text-[11px] font-medium hover:opacity-85 transition-opacity disabled:opacity-40 shrink-0"
              style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
              title="确认该 Flag 正确并继续运行"
            >
              确认
            </button>
            <button
              type="button"
              onClick={() => setExpanded(true)}
              className="h-6 px-1.5 rounded-full text-[11px] hover:opacity-85 transition-opacity shrink-0"
              style={{ color: "var(--text-muted)" }}
            >
              详情
            </button>
          </div>
        ) : (
          <button
            type="button"
            onClick={() => setExpanded((prev) => !prev)}
            className="pointer-events-auto inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border text-[11.5px] font-medium transition-colors"
            style={{
              background: "color-mix(in srgb, var(--bg-surface) 92%, transparent)",
              backdropFilter: "blur(14px)",
              WebkitBackdropFilter: "blur(14px)",
              borderColor:
                pendingCount > 0 ? "rgba(217, 119, 6, 0.48)" : "var(--border-strong)",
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
                  setExpanded(false);
                  setRejectingId(null);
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
                          onClick={() => toggleHistory(flag.id)}
                          className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                        >
                          {flag.status === "verified" ? (
                            <CheckCircle2
                              className="w-3.5 h-3.5 shrink-0"
                              style={{ color: "var(--status-run)" }}
                            />
                          ) : (
                            <XCircle
                              className="w-3.5 h-3.5 shrink-0"
                              style={{ color: "#dc2626" }}
                            />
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
                            onClick={() => void handleCopy(flag)}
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
                        onClick={() => void handleCopy(flag)}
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
                          onClick={() => setRejectingId(isRejecting ? null : flag.id)}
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
                          onClick={() => void handleVerify(flag.id, true)}
                          className="h-6 px-2 rounded-lg text-[11px] font-medium flex items-center gap-1 disabled:opacity-40"
                          style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
                        >
                          <CheckCircle2 className="w-3 h-3" />
                          <span>确认并继续</span>
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => void handleVerify(flag.id, false)}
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
                          onChange={(e) => setRejectNote(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              e.preventDefault();
                              void handleReject(flag.id);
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
                          onClick={() => void handleReject(flag.id)}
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

  return (
    <div
      className={`${compact ? "px-3 py-2" : "px-4 py-3"} border-b shrink-0 space-y-2.5`}
      style={{
        background: pendingCount > 0 ? "rgba(217, 119, 6, 0.06)" : "var(--bg-subtle)",
        borderColor: "var(--border-hairline)",
      }}
    >
      <div className="flex items-center justify-between gap-2 text-[11.5px]">
        <div className="flex items-center gap-1.5 font-medium" style={{ color: "var(--text-primary)" }}>
          <Flag className="w-3.5 h-3.5" style={{ color: pendingCount > 0 ? "var(--status-wait)" : "var(--status-run)" }} />
          <span>候选 Flag 人工核验</span>
          {pendingCount > 0 && (
            <span
              className="px-1.5 py-0.5 rounded-full text-[10.5px] font-mono"
              style={{ background: "rgba(217, 119, 6, 0.16)", color: "#b45309" }}
            >
              {pendingCount} 待确认
            </span>
          )}
          {verifiedCount > 0 && (
            <span
              className="px-1.5 py-0.5 rounded-full text-[10.5px] font-mono"
              style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
            >
              {verifiedCount} 已确认
            </span>
          )}
        </div>
        <span className="text-[11px] hidden sm:inline" style={{ color: "var(--text-muted)" }}>
          多 Flag 题目可点击「确认并继续」，错误 Flag 将自动打回 AI 重试
        </span>
      </div>

      <div className="space-y-2 max-h-64 overflow-y-auto thin-scroll">
        {sorted.map((flag) => {
          const isBusy = busyId === flag.id;
          const isRejecting = rejectingId === flag.id;
          return (
            <div
              key={flag.id}
              className="rounded-xl border px-3.5 py-2.5 space-y-2"
              style={{
                background: "var(--bg-surface)",
                borderColor:
                  flag.status === "pending"
                    ? "rgba(217, 119, 6, 0.35)"
                    : flag.status === "verified"
                      ? "rgba(16, 185, 129, 0.35)"
                      : "rgba(220, 38, 38, 0.25)",
              }}
            >
              {/* 第一行：完整 Flag + 复制 / 状态标签 */}
              <div className="flex items-start justify-between gap-3">
                <div className="flex items-start gap-2 min-w-0 flex-1 pt-0.5">
                  {flag.status === "verified" ? (
                    <CheckCircle2 className="w-4 h-4 shrink-0 mt-0.5" style={{ color: "var(--status-run)" }} />
                  ) : flag.status === "rejected" ? (
                    <XCircle className="w-4 h-4 shrink-0 mt-0.5" style={{ color: "#dc2626" }} />
                  ) : (
                    <ShieldCheck className="w-4 h-4 shrink-0 mt-0.5" style={{ color: "var(--status-wait)" }} />
                  )}
                  <code
                    className={`font-mono text-[13px] font-semibold break-all select-all leading-snug ${
                      flag.status === "rejected" ? "line-through opacity-60" : ""
                    }`}
                    style={{ color: "var(--text-primary)" }}
                  >
                    {flag.value}
                  </code>
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    onClick={() => void handleCopy(flag)}
                    className="bui-icon-btn h-7 px-2.5 text-[11px] flex items-center gap-1 border"
                    style={{ borderColor: "var(--border-hairline)" }}
                    title="复制 Flag"
                  >
                    {copiedId === flag.id ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                    <span>{copiedId === flag.id ? "已复制" : "复制"}</span>
                  </button>

                  {flag.status === "verified" && (
                    <span
                      className="px-2 py-1 rounded-md text-[11px] font-medium"
                      style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
                    >
                      已确认正确
                    </span>
                  )}

                  {flag.status === "rejected" && (
                    <span
                      className="px-2 py-1 rounded-md text-[11px] font-medium"
                      style={{ background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }}
                    >
                      已打回 AI
                    </span>
                  )}
                </div>
              </div>

              {/* 第二行：证据备注 */}
              {flag.note && (
                <div
                  className="text-[11.5px] leading-relaxed pl-6 break-words"
                  style={{ color: "var(--text-muted)" }}
                >
                  {flag.note}
                </div>
              )}

              {/* 第三行：来源标签 + 核验操作区 */}
              <div
                className="flex items-center justify-between gap-3 flex-wrap pt-2 border-t"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <span
                  className="font-mono text-[10.5px] px-2 py-0.5 rounded max-w-full sm:max-w-[320px] truncate"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                  title={flag.source}
                >
                  {flag.source}
                </span>

                {flag.status === "pending" && (
                  <div className="flex items-center gap-2 shrink-0 ml-auto">
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => setRejectingId(isRejecting ? null : flag.id)}
                      className="h-7 px-2.5 rounded-lg text-[11.5px] font-medium flex items-center gap-1 border transition-opacity hover:opacity-90 disabled:opacity-40"
                      style={{
                        borderColor: "rgba(220, 38, 38, 0.35)",
                        background: "rgba(220, 38, 38, 0.08)",
                        color: "#dc2626",
                      }}
                      title="Flag 提交失败，自动打回给 AI 重试"
                    >
                      <RotateCcw className="w-3 h-3" />
                      <span>打回重试</span>
                    </button>
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => void handleVerify(flag.id, true)}
                      className="h-7 px-2.5 rounded-lg text-[11.5px] font-medium flex items-center gap-1 transition-opacity hover:opacity-90 disabled:opacity-40"
                      style={{ background: "rgba(16, 185, 129, 0.14)", color: "#047857" }}
                      title="确认该 Flag 正确，并继续运行以寻找其他 Flag"
                    >
                      <CheckCircle2 className="w-3 h-3" />
                      <span>确认并继续</span>
                    </button>
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => void handleVerify(flag.id, false)}
                      className="h-7 px-3 rounded-lg text-[11.5px] font-medium flex items-center gap-1 transition-opacity hover:opacity-90 disabled:opacity-40"
                      style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                      title="确认该 Flag 正确并结束当前任务"
                    >
                      <Check className="w-3 h-3" />
                      <span>确认并完结</span>
                    </button>
                  </div>
                )}
              </div>

              {isRejecting && (
                <div className="flex items-center gap-2 pt-1">
                  <input
                    type="text"
                    value={rejectNote}
                    onChange={(e) => setRejectNote(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void handleReject(flag.id);
                      }
                    }}
                    placeholder="可选：说明打回原因（如：平台提示格式错误 / 这是假 flag）…"
                    className="flex-1 h-7 px-2.5 rounded-lg border bg-transparent outline-none text-[11.5px]"
                    style={{ borderColor: "var(--border-strong)" }}
                    autoFocus
                  />
                  <button
                    type="button"
                    disabled={isBusy}
                    onClick={() => void handleReject(flag.id)}
                    className="h-7 px-3 rounded-lg text-[11px] font-medium text-white bg-red-600 hover:bg-red-700 disabled:opacity-40"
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
  );
}
