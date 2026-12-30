import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Download, Plus, RefreshCw, ShieldCheck, Trash2 } from "lucide-react";
import {
  getToolPermissions,
  listAuditLogs,
  updateToolPermissions,
} from "../../api/toolPermissions";
import type {
  ToolAuditDecision,
  ToolAuditEntry,
  ToolPermissionAction,
  ToolPermissionPolicy,
} from "../../api/types";
import type {
  SettingsSectionContext,
  SettingsSectionDefinition,
} from "./settingsTypes";

const ACTIONS: readonly ToolPermissionAction[] = ["allow", "ask", "deny"];
const AUDIT_DECISIONS: readonly ToolAuditDecision[] = [
  "auto_allowed",
  "allow_once",
  "allow_session",
  "allow_global",
  "policy_denied",
  "user_denied",
  "cancelled",
];

function PermissionsSettingsTab({
  open,
  isActive,
  onToast,
}: SettingsSectionContext) {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<ToolPermissionPolicy | null>(null);
  const [savingPolicy, setSavingPolicy] = useState(false);
  const [newTool, setNewTool] = useState("");
  const [newPrefix, setNewPrefix] = useState("");
  const [newAction, setNewAction] = useState<ToolPermissionAction>("allow");

  const [auditEntries, setAuditEntries] = useState<ToolAuditEntry[]>([]);
  const [auditTotal, setAuditTotal] = useState(0);
  const [loadingAudit, setLoadingAudit] = useState(false);
  const [toolFilter, setToolFilter] = useState("");
  const [decisionFilter, setDecisionFilter] = useState<"" | ToolAuditDecision>(
    "",
  );

  const loadPolicy = useCallback(async () => {
    try {
      const loaded = await getToolPermissions();
      setPolicy(loaded);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  }, [onToast]);

  const loadAudit = useCallback(async () => {
    setLoadingAudit(true);
    try {
      const page = await listAuditLogs({
        toolName: toolFilter.trim() || undefined,
        decision: decisionFilter || undefined,
        limit: 50,
      });
      setAuditEntries(page.entries);
      setAuditTotal(page.total);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingAudit(false);
    }
  }, [decisionFilter, onToast, toolFilter]);

  useEffect(() => {
    if (!open || !isActive) return;
    void loadPolicy();
    void loadAudit();
  }, [open, isActive, loadPolicy, loadAudit]);

  const savePolicy = async (next: ToolPermissionPolicy) => {
    setSavingPolicy(true);
    try {
      const saved = await updateToolPermissions(next);
      setPolicy(saved);
      onToast("success", t("permissionsSaved"));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSavingPolicy(false);
    }
  };

  const handleAddRule = async () => {
    if (!policy) return;
    const tool = newTool.trim();
    if (!tool) return;
    const command_prefix = newPrefix.trim() || undefined;
    await savePolicy({
      ...policy,
      rules: [
        ...policy.rules,
        {
          tool,
          ...(command_prefix ? { command_prefix } : {}),
          action: newAction,
        },
      ],
    });
    setNewTool("");
    setNewPrefix("");
  };

  const handleRemoveRule = async (index: number) => {
    if (!policy) return;
    await savePolicy({
      ...policy,
      rules: policy.rules.filter((_, i) => i !== index),
    });
  };

  const handleExportJsonl = () => {
    const content = auditEntries.map((entry) => JSON.stringify(entry)).join("\n");
    const blob = new Blob([content], { type: "application/x-ndjson" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = `tool-audit-${new Date().toISOString().slice(0, 10)}.jsonl`;
    link.click();
    URL.revokeObjectURL(url);
  };

  const actionLabel = (action: ToolPermissionAction) => {
    if (action === "allow") return t("permissionsActionAllow");
    if (action === "ask") return t("permissionsActionAsk");
    return t("permissionsActionDeny");
  };

  return (
    <div className="space-y-6">
      {/* Default Policy */}
      <section className="space-y-3">
        <div>
          <h3
            className="text-[14px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {t("permissionsDefaultsTitle")}
          </h3>
          <p
            className="mt-0.5 text-[12px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("permissionsDefaultsDesc")}
          </p>
        </div>

        {policy && (
          <div className="grid gap-3 sm:grid-cols-2">
            <label
              className="flex flex-col gap-1.5 rounded-xl border p-3"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span
                className="text-[12px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                {t("permissionsReadOnlyLabel")}
              </span>
              <select
                value={policy.default_read_only}
                disabled={savingPolicy}
                onChange={(e) =>
                  void savePolicy({
                    ...policy,
                    default_read_only: e.target.value as ToolPermissionAction,
                  })
                }
                className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              >
                {ACTIONS.map((action) => (
                  <option key={action} value={action}>
                    {actionLabel(action)}
                  </option>
                ))}
              </select>
            </label>

            <label
              className="flex flex-col gap-1.5 rounded-xl border p-3"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span
                className="text-[12px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                {t("permissionsMutatingLabel")}
              </span>
              <select
                value={policy.default_mutating}
                disabled={savingPolicy}
                onChange={(e) =>
                  void savePolicy({
                    ...policy,
                    default_mutating: e.target.value as ToolPermissionAction,
                  })
                }
                className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              >
                {ACTIONS.map((action) => (
                  <option key={action} value={action}>
                    {actionLabel(action)}
                  </option>
                ))}
              </select>
            </label>
          </div>
        )}
      </section>

      {/* Explicit Rules */}
      <section className="space-y-3">
        <h3
          className="text-[14px] font-semibold"
          style={{ color: "var(--text-primary)" }}
        >
          {t("permissionsRulesTitle")}
        </h3>

        <div className="flex flex-wrap gap-2">
          <input
            type="text"
            value={newTool}
            onChange={(e) => setNewTool(e.target.value)}
            placeholder={t("permissionsToolPlaceholder")}
            className="h-8 min-w-[200px] flex-1 rounded-lg border px-2.5 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          />
          <input
            type="text"
            value={newPrefix}
            onChange={(e) => setNewPrefix(e.target.value)}
            placeholder={t("permissionsPrefixPlaceholder")}
            className="h-8 min-w-[180px] flex-1 rounded-lg border px-2.5 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          />
          <select
            value={newAction}
            onChange={(e) =>
              setNewAction(e.target.value as ToolPermissionAction)
            }
            className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            {ACTIONS.map((action) => (
              <option key={action} value={action}>
                {actionLabel(action)}
              </option>
            ))}
          </select>
          <Button
            type="button"
            disabled={savingPolicy || !newTool.trim()}
            onClick={() => void handleAddRule()}
            className="inline-flex h-8 items-center gap-1 rounded-lg px-3 text-[12.5px] font-medium disabled:opacity-50"
            style={{
              backgroundColor: "var(--accent)",
              color: "var(--accent-fg)",
            }}
          >
            <Plus className="h-3.5 w-3.5" />
            <span>{t("permissionsAddRule")}</span>
          </Button>
        </div>

        {!policy || policy.rules.length === 0 ? (
          <p className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t("permissionsRulesEmpty")}
          </p>
        ) : (
          <div
            className="divide-y rounded-xl border"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            {policy.rules.map((rule, index) => (
              <div
                key={`${rule.tool}:${rule.command_prefix ?? ""}`}
                className="flex items-center justify-between gap-3 px-3 py-2 text-[12.5px]"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <code className="font-mono font-medium">{rule.tool}</code>
                  {rule.command_prefix && (
                    <code
                      className="rounded px-1.5 py-0.5 font-mono text-[11.5px]"
                      style={{
                        backgroundColor: "var(--bg-hover)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {rule.command_prefix}
                    </code>
                  )}
                  <span
                    className="rounded-full border px-2 py-0.5 text-[11px]"
                    style={{
                      borderColor: "var(--border-hairline)",
                      color:
                        rule.action === "deny"
                          ? "var(--status-error)"
                          : "var(--text-secondary)",
                    }}
                  >
                    {actionLabel(rule.action)}
                  </span>
                </div>
                <Button
                  type="button"
                  disabled={savingPolicy}
                  onClick={() => void handleRemoveRule(index)}
                  className="inline-flex h-7 w-7 items-center justify-center rounded-md transition-colors hover:bg-[var(--bg-hover)]"
                  style={{ color: "var(--text-muted)" }}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </Button>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Audit Log */}
      <section className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3
            className="text-[14px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {t("auditLogsTitle")} ({auditTotal})
          </h3>
          <div className="flex items-center gap-1.5">
            <Button
              type="button"
              disabled={loadingAudit}
              onClick={() => void loadAudit()}
              className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-strong)" }}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>{t("auditRefresh")}</span>
            </Button>
            <Button
              type="button"
              disabled={auditEntries.length === 0}
              onClick={handleExportJsonl}
              className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{ borderColor: "var(--border-strong)" }}
            >
              <Download className="h-3.5 w-3.5" />
              <span>{t("auditExportJsonl")}</span>
            </Button>
          </div>
        </div>

        <div className="flex flex-wrap gap-2">
          <input
            type="text"
            value={toolFilter}
            onChange={(e) => setToolFilter(e.target.value)}
            placeholder={t("auditFilterToolPlaceholder")}
            className="h-8 min-w-[180px] flex-1 rounded-lg border px-2.5 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          />
          <select
            value={decisionFilter}
            onChange={(e) =>
              setDecisionFilter(e.target.value as "" | ToolAuditDecision)
            }
            className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            <option value="">{t("auditFilterAllDecisions")}</option>
            {AUDIT_DECISIONS.map((decision) => (
              <option key={decision} value={decision}>
                {decision}
              </option>
            ))}
          </select>
        </div>

        {auditEntries.length === 0 ? (
          <p className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t("auditLogsEmpty")}
          </p>
        ) : (
          <div
            className="max-h-72 divide-y overflow-auto rounded-xl border"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            {auditEntries.map((entry) => (
              <div key={entry.id} className="space-y-1 px-3 py-2 text-[12px]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <code className="font-mono font-semibold">
                      {entry.tool_name}
                    </code>
                    <span
                      className="rounded px-1.5 py-0.5 text-[10.5px]"
                      style={{
                        backgroundColor: "var(--bg-hover)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {entry.decision}
                    </span>
                    <span
                      className="rounded px-1.5 py-0.5 text-[10.5px]"
                      style={{
                        color:
                          entry.outcome === "denied" ||
                          entry.outcome === "error"
                            ? "var(--status-error)"
                            : "var(--text-muted)",
                      }}
                    >
                      {entry.outcome}
                    </span>
                    {entry.matched_rule && (
                      <span
                        className="font-mono text-[10.5px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {entry.matched_rule}
                      </span>
                    )}
                  </div>
                  <span
                    className="font-mono text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {entry.duration_ms}ms · {entry.timestamp.slice(0, 19).replace("T", " ")}
                  </span>
                </div>
                <div
                  className="truncate font-mono text-[11px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  {entry.arguments_summary}
                </div>
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

export const permissionsSettingsSection: SettingsSectionDefinition = {
  id: "permissions",
  labelKey: "permissionsTab",
  Icon: ShieldCheck,
  panelClassName: "max-w-3xl",
  render: (ctx) => <PermissionsSettingsTab {...ctx} />,
};
