import { memo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { ShieldAlert, Check, Globe, Layers, X } from "lucide-react";
import type { ApprovalDecision, PendingApproval } from "../../api/types";

interface ApprovalBannerProps {
  approvals: PendingApproval[];
  onResolve: (approvalId: string, decision: ApprovalDecision) => Promise<void>;
}

function formatArgsPreview(args: unknown): string {
  try {
    const text = JSON.stringify(args, null, 2);
    return text.length > 420 ? `${text.slice(0, 420)}\n…` : text;
  } catch {
    return String(args);
  }
}

export const ApprovalBanner = memo(function ApprovalBanner({
  approvals,
  onResolve,
}: ApprovalBannerProps) {
  const { t } = useTranslation();
  const [submittingId, setSubmittingId] = useState<string | null>(null);
  const [denyReasons, setDenyReasons] = useState<Record<string, string>>({});

  if (approvals.length === 0) return null;

  const submit = async (approvalId: string, decision: ApprovalDecision) => {
    setSubmittingId(approvalId);
    try {
      await onResolve(approvalId, decision);
    } finally {
      setSubmittingId((prev) => (prev === approvalId ? null : prev));
    }
  };

  return (
    <div className="mx-auto max-h-[50vh] w-full max-w-[var(--chat-max-w,760px)] space-y-2 overflow-y-auto px-4">
      {approvals.map((item) => {
        const busy = submittingId === item.approval_id;
        const prefix = item.suggested_command_prefix;
        const sourceLabel =
          item.tool_source === "builtin"
            ? t("approvalSourceBuiltin")
            : item.tool_source;

        return (
          <div
            key={item.approval_id}
            className="rounded-xl border px-4 py-3 shadow-lg"
            style={{
              backgroundColor: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
            }}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <ShieldAlert
                  className="h-4 w-4 shrink-0"
                  style={{ color: "var(--accent-warm)" }}
                />
                <span
                  className="text-[13px] font-semibold"
                  style={{ color: "var(--text-primary)" }}
                >
                  {t("approvalRequestedTitle")}
                </span>
                <code
                  className="rounded px-1.5 py-0.5 font-mono text-[12px]"
                  style={{
                    backgroundColor: "var(--bg-hover)",
                    color: "var(--text-primary)",
                  }}
                >
                  {item.tool_name}
                </code>
                <span
                  className="rounded-full border px-2 py-0.5 text-[11px]"
                  style={{
                    borderColor: "var(--border-hairline)",
                    color: "var(--text-muted)",
                  }}
                >
                  {sourceLabel}
                </span>
              </div>
            </div>

            <pre
              className="mt-2 max-h-32 overflow-auto rounded-lg p-2.5 font-mono text-[11.5px] leading-relaxed"
              style={{
                backgroundColor: "var(--bg-canvas)",
                color: "var(--text-secondary)",
              }}
            >
              {formatArgsPreview(item.arguments)}
            </pre>

            <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                disabled={busy}
                onClick={() =>
                  void submit(item.approval_id, { decision: "allow_once" })
                }
                className="inline-flex h-7 items-center gap-1 rounded-lg px-2.5 text-[12px] font-medium transition-opacity disabled:opacity-50"
                style={{
                  backgroundColor: "var(--accent-solid)",
                  color: "var(--accent-solid-text)",
                }}
              >
                <Check className="h-3.5 w-3.5" />
                <span>{t("approvalAllowOnce")}</span>
              </Button>

              {prefix ? (
                <>
                  <Button
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      void submit(item.approval_id, {
                        decision: "allow_session",
                        command_prefix: prefix,
                      })
                    }
                    className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                    style={{
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <Layers className="h-3.5 w-3.5" />
                    <span>{t("approvalAllowSessionPrefix", { prefix })}</span>
                  </Button>
                  <Button
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      void submit(item.approval_id, {
                        decision: "allow_global",
                        command_prefix: prefix,
                      })
                    }
                    className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                    style={{
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <Globe className="h-3.5 w-3.5" />
                    <span>{t("approvalAllowGlobalPrefix", { prefix })}</span>
                  </Button>
                </>
              ) : null}

              <Button
                type="button"
                disabled={busy}
                onClick={() =>
                  void submit(item.approval_id, { decision: "allow_session" })
                }
                className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                style={{
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              >
                <Layers className="h-3.5 w-3.5" />
                <span>{t("approvalAllowSession")}</span>
              </Button>

              <Button
                type="button"
                disabled={busy}
                onClick={() =>
                  void submit(item.approval_id, { decision: "allow_global" })
                }
                className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                style={{
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              >
                <Globe className="h-3.5 w-3.5" />
                <span>{t("approvalAllowGlobal")}</span>
              </Button>

              <div className="ml-auto flex items-center gap-1.5">
                <input
                  type="text"
                  value={denyReasons[item.approval_id] ?? ""}
                  onChange={(e) =>
                    setDenyReasons((prev) => ({
                      ...prev,
                      [item.approval_id]: e.target.value,
                    }))
                  }
                  placeholder={t("approvalDenyReasonPlaceholder")}
                  disabled={busy}
                  className="h-7 w-40 rounded-lg border px-2 text-[11.5px] outline-none"
                  style={{
                    backgroundColor: "var(--bg-canvas)",
                    borderColor: "var(--border-hairline)",
                    color: "var(--text-primary)",
                  }}
                />
                <Button
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void submit(item.approval_id, {
                      decision: "deny",
                      reason: denyReasons[item.approval_id]?.trim() || undefined,
                    })
                  }
                  className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                  style={{
                    borderColor: "var(--status-error)",
                    color: "var(--status-error)",
                  }}
                >
                  <X className="h-3.5 w-3.5" />
                  <span>{t("approvalDeny")}</span>
                </Button>
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
});
