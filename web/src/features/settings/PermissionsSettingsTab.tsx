import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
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
import { ScrollPane } from "../../components/ui/ScrollPane";
import { SelectField } from "../../components/ui/SelectField";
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
  const [ruleFormOpen, setRuleFormOpen] = useState(false);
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
    if (!open) {
      setRuleFormOpen(false);
      return;
    }
    if (!isActive) return;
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
    setRuleFormOpen(false);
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

  const actionOptions = ACTIONS.map((action) => ({
    value: action,
    label: actionLabel(action),
  }));

  const decisionOptions: { value: "" | ToolAuditDecision; label: string }[] = [
    { value: "", label: t("auditFilterAllDecisions") },
    ...AUDIT_DECISIONS.map((decision) => ({
      value: decision,
      label: decision,
    })),
  ];

  return (
    <div className="space-y-6">
      {/* Default Policy */}
      <section className="space-y-2.5">
        <span
          className="block text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("permissionsDefaultsTitle")}
        </span>

        {policy && (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div
              className="flex flex-col gap-1.5 rounded-xl border p-3"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span
                className="text-[12px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                {t("permissionsReadOnlyLabel")}
              </span>
              <SelectField
                value={policy.default_read_only}
                options={actionOptions}
                disabled={savingPolicy}
                onValueChange={(value) =>
                  void savePolicy({
                    ...policy,
                    default_read_only: value,
                  })
                }
                className="w-full"
              />
            </div>

            <div
              className="flex flex-col gap-1.5 rounded-xl border p-3"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <span
                className="text-[12px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                {t("permissionsMutatingLabel")}
              </span>
              <SelectField
                value={policy.default_mutating}
                options={actionOptions}
                disabled={savingPolicy}
                onValueChange={(value) =>
                  void savePolicy({
                    ...policy,
                    default_mutating: value,
                  })
                }
                className="w-full"
              />
            </div>
          </div>
        )}
      </section>

      {/* Explicit Rules */}
      <section className="space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <span
            className="text-[12px] font-medium"
            style={{ color: "var(--text-secondary)" }}
          >
            {t("permissionsRulesTitle")} ({policy?.rules.length ?? 0})
          </span>
          <Button
            type="button"
            onClick={() => setRuleFormOpen((prev) => !prev)}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: "var(--border-strong)",
              background: ruleFormOpen
                ? "var(--bg-subtle)"
                : "var(--bg-surface)",
            }}
          >
            <Plus className="h-3.5 w-3.5" />
            <span>{t("permissionsAddRule")}</span>
          </Button>
        </div>

        <AnimatePresence initial={false}>
          {ruleFormOpen && (
            <motion.div
              key="add-rule-form"
              initial={{ opacity: 0, height: 0 }}
              animate={{ opacity: 1, height: "auto" }}
              exit={{ opacity: 0, height: 0 }}
              transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
              className="overflow-hidden"
            >
              <div
                className="flex flex-wrap gap-2 rounded-xl border p-3"
                style={{
                  borderColor: "var(--border-strong)",
                  background: "var(--bg-surface)",
                }}
              >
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
                <SelectField
                  value={newAction}
                  options={actionOptions}
                  onValueChange={setNewAction}
                />
                <Button
                  type="button"
                  disabled={savingPolicy || !newTool.trim()}
                  onClick={() => void handleAddRule()}
                  className="inline-flex h-8 items-center gap-1 rounded-lg px-3 text-[12.5px] font-medium disabled:opacity-50"
                  style={{
                    backgroundColor: "var(--accent-solid)",
                    color: "var(--accent-solid-text)",
                  }}
                >
                  <Plus className="h-3.5 w-3.5" />
                  <span>{t("permissionsAddRule")}</span>
                </Button>
              </div>
            </motion.div>
          )}
        </AnimatePresence>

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
      <section className="space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span
            className="text-[12px] font-medium"
            style={{ color: "var(--text-secondary)" }}
          >
            {t("auditLogsTitle")} ({auditTotal})
          </span>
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
          <SelectField
            value={decisionFilter}
            options={decisionOptions}
            onValueChange={setDecisionFilter}
          />
        </div>

        {auditEntries.length === 0 ? (
          <p className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t("auditLogsEmpty")}
          </p>
        ) : (
          <ScrollPane
            className="max-h-72 rounded-xl border"
            rootStyle={{ borderColor: "var(--border-hairline)" }}
            viewportClassName="max-h-72 overflow-y-auto overflow-x-hidden"
            contentClassName="block w-full min-w-0 divide-y"
          >
            {auditEntries.map((entry) => {
              const abnormal =
                entry.outcome === "denied" ||
                entry.outcome === "error" ||
                entry.outcome === "cancelled";
              return (
                <div
                  key={entry.id}
                  className="min-w-0 space-y-1 px-3 py-2 text-[12px]"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-2">
                      <code className="font-mono font-semibold">
                        {entry.tool_name}
                      </code>
                      <span
                        className="text-[11.5px]"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        {entry.decision}
                      </span>
                      {abnormal ? (
                        <span
                          className="rounded border px-1.5 py-0.5 text-[11px]"
                          style={{
                            borderColor: "var(--status-error)",
                            color: "var(--status-error)",
                          }}
                        >
                          {entry.outcome}
                        </span>
                      ) : null}
                      {entry.matched_rule && (
                        <span
                          className="font-mono text-[11px]"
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
                      {entry.duration_ms}ms ·{" "}
                      {entry.timestamp.slice(0, 19).replace("T", " ")}
                    </span>
                  </div>
                  <div
                    className="break-all font-mono text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {entry.arguments_summary}
                  </div>
                </div>
              );
            })}
          </ScrollPane>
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
