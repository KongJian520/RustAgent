import { useState } from "react";
import { Check, CheckCircle2, Copy, Flag, RotateCcw, ShieldCheck, XCircle } from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import type { CandidateFlagItem } from "../types/protocol";

interface FlagReviewBarProps {
  flags: CandidateFlagItem[];
  compact?: boolean;
}

export function FlagReviewBar({ flags, compact = false }: FlagReviewBarProps) {
  const { reviewFlag } = useWorkbenchStore();
  const [busyId, setBusyId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [rejectingId, setRejectingId] = useState<string | null>(null);
  const [rejectNote, setRejectNote] = useState("");

  if (!flags.length) return null;

  const sorted = [...flags].sort((a, b) => {
    const rank = (s: CandidateFlagItem["status"]) => (s === "pending" ? 0 : s === "verified" ? 1 : 2);
    if (rank(a.status) !== rank(b.status)) return rank(a.status) - rank(b.status);
    return b.detectedAtMs - a.detectedAtMs;
  });

  const pendingCount = flags.filter((f) => f.status === "pending").length;
  const verifiedCount = flags.filter((f) => f.status === "verified").length;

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
