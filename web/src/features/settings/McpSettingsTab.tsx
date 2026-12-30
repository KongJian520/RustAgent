import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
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
import type {
  SettingsSectionContext,
  SettingsSectionDefinition,
} from "./settingsTypes";

function McpSettingsTab({ open, isActive, onToast }: SettingsSectionContext) {
  const { t } = useTranslation();
  const [servers, setServers] = useState<McpServerStatus[]>([]);
  const [saving, setSaving] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);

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
    if (!open || !isActive) return;
    void load();
  }, [open, isActive, load]);

  const persist = async (nextConfigs: McpServerConfig[]) => {
    setSaving(true);
    try {
      const res = await updateMcpServers({ servers: nextConfigs });
      setServers(res.servers);
      onToast("success", t("mcpSaved"));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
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
    await persist([...servers.map((s) => s.config), next]);
    setId("");
    setDescription("");
    setCommand("");
    setArgsText("");
    setCwd("");
    setUrl("");
    setCredentialId("");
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
    <div className="space-y-6">
      <section className="space-y-2">
        <div>
          <h3
            className="text-[14px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {t("mcpTitle")}
          </h3>
          <p
            className="mt-0.5 text-[12px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("mcpDesc")}
          </p>
        </div>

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
                <div key={cfg.id} className="space-y-2 px-3.5 py-3 text-[12.5px]">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <code className="font-mono font-semibold">{cfg.id}</code>
                      <span
                        className="rounded-full border px-2 py-0.5 text-[10.5px]"
                        style={{
                          borderColor: "var(--border-hairline)",
                          color: "var(--text-muted)",
                        }}
                      >
                        {cfg.transport.type} · {cfg.tool_loading}
                      </span>
                      <span
                        className="rounded-full px-2 py-0.5 text-[10.5px]"
                        style={{
                          backgroundColor: "var(--bg-hover)",
                          color: item.connected
                            ? "var(--accent)"
                            : "var(--text-muted)",
                        }}
                      >
                        {!cfg.enabled
                          ? t("mcpStatusDisabled")
                          : item.connected
                            ? t("mcpStatusConnected")
                            : t("mcpStatusStandby")}
                      </span>
                      <span
                        className="text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {t("mcpCachedToolsCount", {
                          count: item.cached_tools.length,
                        })}
                      </span>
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
                    className="truncate font-mono text-[11px]"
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

      {/* Add MCP Server Form */}
      <section
        className="space-y-3 rounded-xl border p-4"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <h4
          className="text-[13px] font-semibold"
          style={{ color: "var(--text-primary)" }}
        >
          {t("mcpAddTitle")}
        </h4>

        <div className="grid gap-2.5 sm:grid-cols-2">
          <input
            type="text"
            value={id}
            onChange={(e) => setId(e.target.value)}
            placeholder={t("mcpIdPlaceholder")}
            className="h-8 rounded-lg border px-2.5 text-[12.5px] outline-none"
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
            className="h-8 rounded-lg border px-2.5 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          />
          <select
            value={transportType}
            onChange={(e) =>
              setTransportType(e.target.value as "stdio" | "http")
            }
            className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            <option value="stdio">stdio</option>
            <option value="http">Streamable HTTP</option>
          </select>
          <select
            value={toolLoading}
            onChange={(e) => setToolLoading(e.target.value as McpToolLoading)}
            className="h-8 rounded-lg border px-2 text-[12.5px] outline-none"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            <option value="on_demand">{t("mcpLoadingOnDemand")}</option>
            <option value="eager">{t("mcpLoadingEager")}</option>
          </select>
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

        <Button
          type="button"
          disabled={
            saving ||
            !id.trim() ||
            (transportType === "stdio" ? !command.trim() : !url.trim())
          }
          onClick={() => void handleAdd()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-[12.5px] font-medium disabled:opacity-50"
          style={{
            backgroundColor: "var(--accent)",
            color: "var(--accent-fg)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("mcpAddButton")}</span>
        </Button>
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
