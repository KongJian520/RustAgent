import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
import { Plug, Plus, RefreshCw, Trash2, Zap } from "lucide-react";
import {
  listMcpServers,
  testMcpServer,
  updateMcpServers,
} from "../../api/mcp";
import type {
  McpServerConfig,
  McpServerStatus,
  McpToolLoading,
} from "../../api/types";
import { SelectField } from "../../components/ui/SelectField";
import type {
  SettingsSectionContext,
  SettingsSectionDefinition,
} from "./settingsTypes";

function McpSettingsTab({ open, isActive, onToast }: SettingsSectionContext) {
  const { t } = useTranslation();
  const [servers, setServers] = useState<McpServerStatus[]>([]);
  const [saving, setSaving] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);

  const [id, setId] = useState("");
  const [description, setDescription] = useState("");
  const [transportType, setTransportType] = useState<"stdio" | "http">("stdio");
  const [command, setCommand] = useState("");
  const [argsText, setArgsText] = useState("");
  const [cwd, setCwd] = useState("");
  const [url, setUrl] = useState("");
  const [credentialId, setCredentialId] = useState("");
  const [toolLoading, setToolLoading] = useState<McpToolLoading>("on_demand");

  const load = useCallback(async () => {
    try {
      const res = await listMcpServers();
      setServers(res.servers);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  }, [onToast]);

  useEffect(() => {
    if (!open) {
      setFormOpen(false);
      return;
    }
    if (!isActive) return;
    void load();
  }, [open, isActive, load]);

  const resetForm = () => {
    setId("");
    setDescription("");
    setTransportType("stdio");
    setCommand("");
    setArgsText("");
    setCwd("");
    setUrl("");
    setCredentialId("");
    setToolLoading("on_demand");
  };

  const closeForm = () => {
    setFormOpen(false);
    resetForm();
  };

  const persist = async (nextConfigs: McpServerConfig[]): Promise<boolean> => {
    setSaving(true);
    try {
      const res = await updateMcpServers({ servers: nextConfigs });
      setServers(res.servers);
      onToast("success", t("mcpSaved"));
      return true;
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const handleAdd = async () => {
    const cleanId = id.trim();
    if (!cleanId) return;
    const args = argsText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    const transport =
      transportType === "stdio"
        ? {
            type: "stdio" as const,
            command: command.trim(),
            args,
            ...(cwd.trim() ? { cwd: cwd.trim() } : {}),
            env: {},
          }
        : {
            type: "http" as const,
            url: url.trim(),
            ...(credentialId.trim()
              ? { credential_id: credentialId.trim() }
              : {}),
            headers: {},
          };
    const next: McpServerConfig = {
      id: cleanId,
      enabled: true,
      description: description.trim(),
      transport,
      tool_loading: toolLoading,
      startup_timeout_ms: 30_000,
      call_timeout_ms: 90_000,
    };
    const ok = await persist([...servers.map((s) => s.config), next]);
    if (ok) {
      closeForm();
    }
  };

  const handleToggle = async (targetId: string) => {
    await persist(
      servers.map((s) =>
        s.config.id === targetId
          ? { ...s.config, enabled: !s.config.enabled }
          : s.config,
      ),
    );
  };

  const handleDelete = async (targetId: string) => {
    await persist(
      servers.filter((s) => s.config.id !== targetId).map((s) => s.config),
    );
  };

  const handleTest = async (targetId: string) => {
    setTestingId(targetId);
    try {
      const result = await testMcpServer(targetId);
      onToast(
        "success",
        t("mcpTestSuccess", { id: targetId, count: result.tools.length }),
      );
      await load();
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
      await load();
    } finally {
      setTestingId((prev) => (prev === targetId ? null : prev));
    }
  };

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <h3
            className="text-[14px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {t("mcpTitle")} ({servers.length})
          </h3>
          <p
            className="mt-0.5 text-[12px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("mcpDesc")}
          </p>
        </div>
        <Button
          type="button"
          onClick={() => setFormOpen((prev) => !prev)}
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
          style={{
            borderColor: "var(--border-strong)",
            background: formOpen ? "var(--bg-subtle)" : "var(--bg-surface)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("mcpAddTitle")}</span>
        </Button>
      </div>

      {/* Collapsible Add MCP Server Form (aligned with ProvidersSettingsTab) */}
      <AnimatePresence initial={false}>
        {formOpen && (
          <motion.div
            key="add-mcp-form"
            initial={{ opacity: 0, height: 0 }}
            animate={{ opacity: 1, height: "auto" }}
            exit={{ opacity: 0, height: 0 }}
            transition={{
              duration: 0.18,
              ease: [0.22, 1, 0.36, 1],
            }}
            className="overflow-hidden"
          >
            <section
              className="space-y-3 rounded-xl border p-4"
              style={{
                borderColor: "var(--border-strong)",
                background: "var(--bg-surface)",
              }}
            >
              <h4
                className="text-[13px] font-semibold"
                style={{ color: "var(--text-primary)" }}
              >
                {t("mcpAddTitle")}
              </h4>

              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <input
                  type="text"
                  value={id}
                  onChange={(e) => setId(e.target.value)}
                  placeholder={t("mcpIdPlaceholder")}
                  className="h-8 w-full min-w-0 rounded-lg border px-2.5 text-[12.5px] outline-none"
                  style={{
                    backgroundColor: "var(--bg-canvas)",
                    borderColor: "var(--border-strong)",
                    color: "var(--text-primary)",
                  }}
                />
                <input
                  type="text"
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder={t("mcpDescPlaceholder")}
                  className="h-8 w-full min-w-0 rounded-lg border px-2.5 text-[12.5px] outline-none"
                  style={{
                    backgroundColor: "var(--bg-canvas)",
                    borderColor: "var(--border-strong)",
                    color: "var(--text-primary)",
                  }}
                />
                <SelectField
                  value={transportType}
                  options={[
                    { value: "stdio", label: "stdio" },
                    { value: "http", label: "Streamable HTTP" },
                  ]}
                  onValueChange={setTransportType}
                  className="w-full"
                />
                <SelectField
                  value={toolLoading}
                  options={[
                    { value: "on_demand", label: t("mcpLoadingOnDemand") },
                    { value: "eager", label: t("mcpLoadingEager") },
                  ]}
                  onValueChange={setToolLoading}
                  className="w-full"
                />
              </div>

              {transportType === "stdio" ? (
                <div className="space-y-2.5">
                  <input
                    type="text"
                    value={command}
                    onChange={(e) => setCommand(e.target.value)}
                    placeholder={t("mcpCommandPlaceholder")}
                    className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                  <textarea
                    rows={3}
                    value={argsText}
                    onChange={(e) => setArgsText(e.target.value)}
                    placeholder={t("mcpArgsPlaceholder")}
                    className="w-full rounded-lg border p-2.5 font-mono text-[12px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                  <input
                    type="text"
                    value={cwd}
                    onChange={(e) => setCwd(e.target.value)}
                    placeholder={t("mcpCwdPlaceholder")}
                    className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                </div>
              ) : (
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <input
                    type="text"
                    value={url}
                    onChange={(e) => setUrl(e.target.value)}
                    placeholder={t("mcpUrlPlaceholder")}
                    className="h-8 rounded-lg border px-2.5 font-mono text-[12px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                  <input
                    type="text"
                    value={credentialId}
                    onChange={(e) => setCredentialId(e.target.value)}
                    placeholder={t("mcpCredentialPlaceholder")}
                    className="h-8 rounded-lg border px-2.5 font-mono text-[12px] outline-none"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                </div>
              )}

              <div className="flex items-center justify-end gap-2 pt-1">
                <Button
                  type="button"
                  disabled={saving}
                  onClick={closeForm}
                  className="inline-flex h-8 items-center rounded-lg border px-3 text-[12px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                  style={{
                    borderColor: "var(--border-strong)",
                    color: "var(--text-secondary)",
                  }}
                >
                  {t("cancel")}
                </Button>
                <Button
                  type="button"
                  disabled={
                    saving ||
                    !id.trim() ||
                    (transportType === "stdio" ? !command.trim() : !url.trim())
                  }
                  onClick={() => void handleAdd()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-[12px] font-medium disabled:opacity-50"
                  style={{
                    backgroundColor: "var(--accent-solid)",
                    color: "var(--accent-solid-text)",
                  }}
                >
                  <Plus className="h-3.5 w-3.5" />
                  <span>{t("mcpAddButton")}</span>
                </Button>
              </div>
            </section>
          </motion.div>
        )}
      </AnimatePresence>

      <section className="space-y-2">
        {servers.length === 0 ? (
          <p className="text-[12px]" style={{ color: "var(--text-muted)" }}>
            {t("mcpEmpty")}
          </p>
        ) : (
          <div
            className="divide-y rounded-xl border"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            {servers.map((item) => {
              const cfg = item.config;
              const isTesting = testingId === cfg.id;
              return (
                <div
                  key={cfg.id}
                  className="min-w-0 space-y-2 px-3.5 py-3 text-[12.5px]"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-2">
                      <code className="font-mono font-semibold">{cfg.id}</code>
                      <span
                        className="text-[12px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {cfg.transport.type} · {cfg.tool_loading} ·{" "}
                        {t("mcpCachedToolsCount", {
                          count: item.cached_tools.length,
                        })}
                      </span>
                      {!cfg.enabled && (
                        <span
                          className="rounded-full border px-2 py-0.5 text-[11px]"
                          style={{
                            borderColor: "var(--border-strong)",
                            color: "var(--text-muted)",
                          }}
                        >
                          {t("mcpStatusDisabled")}
                        </span>
                      )}
                    </div>

                    <div className="flex items-center gap-1.5">
                      <Button
                        type="button"
                        disabled={saving || isTesting || !cfg.enabled}
                        onClick={() => void handleTest(cfg.id)}
                        className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11.5px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                        style={{ borderColor: "var(--border-strong)" }}
                      >
                        {isTesting ? (
                          <RefreshCw className="h-3 w-3 animate-spin" />
                        ) : (
                          <Zap className="h-3 w-3" />
                        )}
                        <span>{t("mcpTestButton")}</span>
                      </Button>
                      <Button
                        type="button"
                        disabled={saving}
                        onClick={() => void handleToggle(cfg.id)}
                        className="inline-flex h-7 items-center rounded-lg border px-2 text-[11.5px] hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-strong)" }}
                      >
                        {cfg.enabled ? t("mcpDisable") : t("mcpEnable")}
                      </Button>
                      <Button
                        type="button"
                        disabled={saving}
                        onClick={() => void handleDelete(cfg.id)}
                        className="inline-flex h-7 w-7 items-center justify-center rounded-md hover:bg-[var(--bg-hover)]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>

                  {cfg.description && (
                    <p
                      className="text-[11.5px]"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {cfg.description}
                    </p>
                  )}

                  <div
                    className="break-all font-mono text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {cfg.transport.type === "stdio"
                      ? `${cfg.transport.command} ${cfg.transport.args.join(" ")}`
                      : cfg.transport.url}
                  </div>

                  {item.last_error && (
                    <p
                      className="text-[11.5px]"
                      style={{ color: "var(--status-error)" }}
                    >
                      {item.last_error}
                    </p>
                  )}

                  {item.cached_tools.length > 0 && (
                    <div className="flex flex-wrap gap-1 pt-0.5">
                      {item.cached_tools.slice(0, 16).map((tool) => (
                        <code
                          key={tool.name}
                          className="rounded px-1.5 py-0.5 font-mono text-[10.5px]"
                          style={{
                            backgroundColor: "var(--bg-canvas)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          {tool.name}
                        </code>
                      ))}
                      {item.cached_tools.length > 16 && (
                        <span
                          className="text-[11px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          +{item.cached_tools.length - 16}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}

export const mcpSettingsSection: SettingsSectionDefinition = {
  id: "mcp",
  labelKey: "mcpTab",
  Icon: Plug,
  panelClassName: "max-w-3xl",
  render: (ctx) => <McpSettingsTab {...ctx} />,
};
