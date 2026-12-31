import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Accordion } from "@base-ui/react/accordion";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
import { ChevronDown, Plug, Plus, RefreshCw, Trash2, Zap } from "lucide-react";
import {
  listMcpServers,
  testMcpServer,
  updateMcpServers,
} from "../../api/mcp";
import type { McpServerConfig, McpServerStatus } from "../../api/types";
import { McpServerForm } from "./McpServerForm";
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
  const [editingId, setEditingId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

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
      setEditingId(null);
      setConfirmDeleteId(null);
      return;
    }
    if (!isActive) return;
    void load();
  }, [open, isActive, load]);

  const openAddForm = () => {
    setConfirmDeleteId(null);
    if (formOpen && !editingId) {
      setFormOpen(false);
      return;
    }
    setEditingId(null);
    setFormOpen(true);
  };

  const closeForm = () => {
    setEditingId(null);
    setFormOpen(false);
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

  const handleSaveNew = async (config: McpServerConfig): Promise<boolean> => {
    return persist([...servers.map((s) => s.config), config]);
  };

  const handleSaveEdited = async (
    config: McpServerConfig,
  ): Promise<boolean> => {
    return persist(
      servers.map((s) => (s.config.id === config.id ? config : s.config)),
    );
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
    const ok = await persist(
      servers.filter((s) => s.config.id !== targetId).map((s) => s.config),
    );
    if (ok) {
      setConfirmDeleteId(null);
      if (editingId === targetId) {
        closeForm();
      }
    }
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
      <div className="flex items-center justify-between gap-2">
        <span
          className="text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("mcpTitle")} ({servers.length})
        </span>
        <Button
          type="button"
          onClick={openAddForm}
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
          style={{
            borderColor: "var(--border-strong)",
            background:
              formOpen && !editingId ? "var(--bg-subtle)" : "var(--bg-surface)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("mcpAddTitle")}</span>
        </Button>
      </div>

      {/* Collapsible Add MCP Server Form */}
      <AnimatePresence initial={false}>
        {formOpen && !editingId && (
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
              className="rounded-xl border p-4"
              style={{
                borderColor: "var(--border-strong)",
                background: "var(--bg-surface)",
              }}
            >
              <McpServerForm
                key="new"
                editingServer={null}
                saving={saving}
                onSave={handleSaveNew}
                onCancel={closeForm}
              />
            </section>
          </motion.div>
        )}
      </AnimatePresence>

      {/* Existing Servers Accordion (aligned with ProvidersSettingsTab) */}
      <Accordion.Root
        value={formOpen && editingId ? [editingId] : []}
        onValueChange={(values) => {
          setConfirmDeleteId(null);
          const next = values[0];
          if (typeof next === "string") {
            setEditingId(next);
            setFormOpen(true);
          } else if (editingId) {
            closeForm();
          }
        }}
        className="space-y-2"
      >
        {servers.map((item) => {
          const cfg = item.config;
          const isOpen = editingId === cfg.id && formOpen;
          const isTesting = testingId === cfg.id;
          const confirmingDelete = confirmDeleteId === cfg.id;

          return (
            <Accordion.Item
              key={cfg.id}
              value={cfg.id}
              className="overflow-hidden rounded-xl border transition-colors"
              style={{
                borderColor: isOpen
                  ? "var(--border-strong)"
                  : "var(--border-hairline)",
                background: "var(--bg-surface)",
              }}
            >
              <div className="flex items-center gap-1 pr-2.5">
                <Accordion.Header className="min-w-0 flex-1">
                  <Accordion.Trigger
                    type="button"
                    className="flex w-full min-w-0 items-center gap-2 px-3.5 py-2.5 text-left outline-none transition-colors hover:bg-[var(--bg-hover)]"
                  >
                    <ChevronDown
                      className="h-4 w-4 shrink-0 transition-transform duration-150"
                      style={{
                        color: "var(--text-muted)",
                        transform: isOpen ? "rotate(180deg)" : "rotate(0deg)",
                      }}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <code className="truncate font-mono text-[13px] font-medium">
                          {cfg.id}
                        </code>
                        <span
                          className="shrink-0 font-mono text-[11px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {cfg.transport.type} · {cfg.tool_loading} ·{" "}
                          {t("mcpCachedToolsCount", {
                            count: item.cached_tools.length,
                          })}
                        </span>
                        {!cfg.enabled && (
                          <span
                            className="rounded-full border px-2 py-0.5 text-[10.5px]"
                            style={{
                              borderColor: "var(--border-strong)",
                              color: "var(--text-muted)",
                            }}
                          >
                            {t("mcpStatusDisabled")}
                          </span>
                        )}
                      </div>
                      <div
                        className="mt-0.5 truncate font-mono text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {cfg.transport.type === "stdio"
                          ? `${cfg.transport.command} ${cfg.transport.args.join(" ")}`
                          : cfg.transport.url}
                      </div>
                    </div>
                  </Accordion.Trigger>
                </Accordion.Header>

                <div className="flex shrink-0 items-center gap-1">
                  {confirmingDelete ? (
                    <>
                      <Button
                        type="button"
                        disabled={saving}
                        onClick={() => void handleDelete(cfg.id)}
                        className="h-7 rounded-md px-2 text-[11.5px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                        style={{ background: "var(--status-error)" }}
                      >
                        {t("delete")}
                      </Button>
                      <Button
                        type="button"
                        onClick={() => setConfirmDeleteId(null)}
                        className="h-7 rounded-md border px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)]"
                        style={{
                          borderColor: "var(--border-strong)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t("cancel")}
                      </Button>
                    </>
                  ) : (
                    <>
                      <Button
                        type="button"
                        disabled={saving || isTesting || !cfg.enabled}
                        onClick={() => void handleTest(cfg.id)}
                        className="inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                        style={{ borderColor: "var(--border-strong)" }}
                      >
                        {isTesting ? (
                          <RefreshCw className="h-3 w-3 animate-spin" />
                        ) : (
                          <Zap className="h-3 w-3" />
                        )}
                        <span className="hidden sm:inline">
                          {t("mcpTestButton")}
                        </span>
                      </Button>
                      <Button
                        type="button"
                        disabled={saving}
                        onClick={() => void handleToggle(cfg.id)}
                        className="inline-flex h-7 items-center rounded-lg border px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-strong)" }}
                      >
                        {cfg.enabled ? t("mcpDisable") : t("mcpEnable")}
                      </Button>
                      <Button
                        type="button"
                        disabled={saving}
                        onClick={() => setConfirmDeleteId(cfg.id)}
                        aria-label={t("delete")}
                        className="bui-icon-btn flex h-7 w-7 items-center justify-center rounded-md hover:text-[var(--status-error)]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </>
                  )}
                </div>
              </div>

              {(item.last_error || item.cached_tools.length > 0) && !isOpen && (
                <div className="space-y-1.5 px-3.5 pb-2.5 pl-9">
                  {item.last_error && (
                    <p
                      className="text-[11.5px]"
                      style={{ color: "var(--status-error)" }}
                    >
                      {item.last_error}
                    </p>
                  )}
                  {item.cached_tools.length > 0 && (
                    <div className="flex flex-wrap gap-1">
                      {item.cached_tools.slice(0, 12).map((tool) => (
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
                      {item.cached_tools.length > 12 && (
                        <span
                          className="text-[11px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          +{item.cached_tools.length - 12}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              )}

              <Accordion.Panel className="h-[var(--accordion-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
                <div
                  className="border-t p-3.5"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  {isOpen && (
                    <McpServerForm
                      key={cfg.id}
                      editingServer={cfg}
                      saving={saving}
                      onSave={handleSaveEdited}
                      onCancel={closeForm}
                    />
                  )}
                </div>
              </Accordion.Panel>
            </Accordion.Item>
          );
        })}

        {servers.length === 0 && !formOpen && (
          <div
            className="rounded-xl border px-4 py-6 text-center text-[12.5px]"
            style={{
              borderColor: "var(--border-hairline)",
              color: "var(--text-muted)",
            }}
          >
            {t("mcpEmpty")}
          </div>
        )}
      </Accordion.Root>
    </div>
  );
}

export const mcpSettingsSection: SettingsSectionDefinition = {
  id: "mcp",
  labelKey: "mcpTab",
  Icon: Plug,
  panelClassName: "space-y-3",
  render: (ctx) => <McpSettingsTab {...ctx} />,
};
