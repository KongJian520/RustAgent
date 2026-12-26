import { useEffect, useState } from "react";
import { ChevronDown, FolderLock, FolderOpen, Loader2, Save, SlidersHorizontal } from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { toast } from "./GlobalToaster";
import type { SettingFieldSchema, SettingsSectionSchema } from "../types/protocol";

interface PluginSettingsPanelProps {
  schemas: SettingsSectionSchema[];
  sections: Record<string, Record<string, unknown>>;
  onOpenProvidersTab?: () => void;
}

function initialFieldDraft(
  field: SettingFieldSchema,
  currentSection: Record<string, unknown> | undefined,
): unknown {
  if (currentSection && field.name in currentSection) {
    return currentSection[field.name];
  }
  return field.defaultValue ?? null;
}

function formatJsonDraft(value: unknown): string {
  if (value === null || value === undefined) return "";
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return "";
  }
}

export function PluginSettingsPanel({
  schemas,
  sections,
  onOpenProvidersTab,
}: PluginSettingsPanelProps) {
  const patchPluginSection = useWorkbenchStore((s) => s.patchPluginSection);
  const runtimePlugins = useWorkbenchStore((s) => s.runtimeConfig?.plugins);
  const enabledMap: Record<string, boolean> = {};
  if (runtimePlugins) {
    for (const p of runtimePlugins) {
      enabledMap[p.id] = p.enabled;
    }
  }
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<string, Record<string, unknown>>>({});
  const [jsonTextDrafts, setJsonTextDrafts] = useState<Record<string, string>>({});
  const [savingId, setSavingId] = useState<string | null>(null);

  useEffect(() => {
    const nextDrafts: Record<string, Record<string, unknown>> = {};
    const nextJson: Record<string, string> = {};
    for (const schema of schemas) {
      const current = sections[schema.pluginId];
      const sectionDraft: Record<string, unknown> = {};
      for (const field of schema.fields) {
        const val = initialFieldDraft(field, current);
        sectionDraft[field.name] = val;
        if (field.kind === "object") {
          nextJson[`${schema.pluginId}.${field.name}`] = formatJsonDraft(val);
        }
      }
      nextDrafts[schema.pluginId] = sectionDraft;
    }
    setDrafts(nextDrafts);
    setJsonTextDrafts(nextJson);
  }, [schemas, sections]);

  if (schemas.length === 0) return null;

  const configurableSchemas = schemas.filter((s) => s.fields.length > 0);
  const hostSchemas = configurableSchemas.filter((s) => s.scope === "host_control_plane");
  const workspaceSchemas = configurableSchemas.filter((s) => s.scope === "workspace");

  const updateField = (pluginId: string, fieldName: string, value: unknown) => {
    setDrafts((prev) => ({
      ...prev,
      [pluginId]: {
        ...(prev[pluginId] ?? {}),
        [fieldName]: value,
      },
    }));
  };

  const handleSave = async (schema: SettingsSectionSchema) => {
    const raw = drafts[schema.pluginId] ?? {};
    const payload: Record<string, unknown> = {};

    for (const field of schema.fields) {
      const value = raw[field.name];
      if (field.kind === "object") {
        const key = `${schema.pluginId}.${field.name}`;
        const text = (jsonTextDrafts[key] ?? "").trim();
        if (!text) {
          if (!field.optional) {
            payload[field.name] = field.defaultValue ?? [];
          }
          continue;
        }
        try {
          payload[field.name] = JSON.parse(text);
        } catch {
          toast.error(`${schema.pluginId}.${field.name} JSON 格式无效`);
          return;
        }
        continue;
      }

      if (value === null || value === undefined) continue;
      if (field.optional && value === "") continue;

      if (field.kind === "uint" || field.kind === "int") {
        const parsed = typeof value === "number" ? value : Number.parseInt(String(value), 10);
        if (Number.isNaN(parsed)) {
          toast.error(`${schema.pluginId}.${field.name} 需要有效整数`);
          return;
        }
        payload[field.name] = parsed;
      } else if (field.kind === "float") {
        const parsed = typeof value === "number" ? value : Number.parseFloat(String(value));
        if (Number.isNaN(parsed)) {
          toast.error(`${schema.pluginId}.${field.name} 需要有效数值`);
          return;
        }
        payload[field.name] = parsed;
      } else if (field.kind === "string_list") {
        if (Array.isArray(value)) {
          payload[field.name] = value.map(String).filter((s) => s.trim().length > 0);
        } else {
          payload[field.name] = String(value)
            .split(/[\n,]/)
            .map((s) => s.trim())
            .filter(Boolean);
        }
      } else {
        payload[field.name] = value;
      }
    }

    setSavingId(schema.pluginId);
    const res = await patchPluginSection(schema.pluginId, payload);
    setSavingId(null);
    if (res.ok) {
      const reloaded = res.reloaded?.includes(schema.pluginId) ?? false;
      if (reloaded) {
        toast.success(`已保存 ${schema.pluginId} 并热重载`);
      } else {
        toast.info(`已保存 ${schema.pluginId} 配置`, "当前插件未启用，开启后将自动生效");
      }
    } else {
      toast.error(`保存 ${schema.pluginId} 失败: ${res.error ?? "未知错误"}`);
    }
  };

  const renderSectionGroup = (
    title: string,
    subtitle: string,
    items: SettingsSectionSchema[],
    Icon: typeof FolderLock,
  ) => {
    if (items.length === 0) return null;
    return (
      <div className="space-y-1.5">
        <div className="flex items-center justify-between pt-1">
          <div
            className="flex items-center gap-1.5 text-[11.5px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            <Icon className="w-3.5 h-3.5" />
            <span>{title}</span>
          </div>
          <span className="text-[10.5px]" style={{ color: "var(--text-muted)" }}>
            {subtitle}
          </span>
        </div>

        <div className="space-y-1.5">
          {items.map((schema) => {
            const isOpen = expandedId === schema.pluginId;
            const isProvider = schema.pluginId === "provider.openai";
            const isDisabled = enabledMap[schema.pluginId] === false;
            const sectionDraft = drafts[schema.pluginId] ?? {};
            const isSaving = savingId === schema.pluginId;

            return (
              <div
                key={schema.pluginId}
                className="rounded-xl border overflow-hidden transition-colors"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: isOpen ? "var(--bg-subtle)" : "transparent",
                }}
              >
                <button
                  type="button"
                  onClick={() => setExpandedId(isOpen ? null : schema.pluginId)}
                  className="w-full flex items-center justify-between px-3.5 py-2.5 text-left"
                >
                  <div className="min-w-0 pr-2">
                    <div className="flex items-center gap-2">
                      <span className="text-[12.5px] font-mono">{schema.pluginId}</span>
                      <span
                        className="px-1.5 py-0.5 rounded text-[10px] font-mono"
                        style={{
                          background: "var(--bg-elevated)",
                          color: "var(--text-muted)",
                        }}
                      >
                        {schema.fields.length} 项
                      </span>
                      {isDisabled && (
                        <span
                          className="px-1.5 py-0.5 rounded text-[10px]"
                          style={{
                            background: "rgba(217, 119, 6, 0.12)",
                            color: "#b45309",
                          }}
                        >
                          未启用
                        </span>
                      )}
                    </div>
                    {schema.doc && (
                      <div
                        className="text-[11px] truncate mt-0.5"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {schema.doc}
                      </div>
                    )}
                  </div>
                  <ChevronDown
                    className={`w-4 h-4 shrink-0 transition-transform ${isOpen ? "rotate-180" : ""}`}
                    style={{ color: "var(--text-muted)" }}
                  />
                </button>

                {isOpen && (
                  <div
                    className="px-3.5 pb-3 pt-2 space-y-3 border-t"
                    style={{ borderColor: "var(--border-hairline)" }}
                  >
                    {isProvider ? (
                      <div
                        className="flex items-center justify-between text-[12px] py-1"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        <span>多槽位 Provider 与 API Key 凭证请在专用页签配置。</span>
                        {onOpenProvidersTab && (
                          <button
                            type="button"
                            onClick={onOpenProvidersTab}
                            className="px-2.5 py-1 rounded-lg text-[11.5px] font-medium border"
                            style={{
                              borderColor: "var(--border-hairline)",
                              background: "var(--bg-elevated)",
                              color: "var(--text-primary)",
                            }}
                          >
                            前往模型与 Provider
                          </button>
                        )}
                      </div>
                    ) : (
                      <>
                        {schema.fields.map((field) => {
                          const val = sectionDraft[field.name];
                          const jsonKey = `${schema.pluginId}.${field.name}`;
                          return (
                            <div key={field.name} className="space-y-1">
                              <div className="flex items-center justify-between gap-2">
                                <label className="flex items-center gap-1.5 text-[12px] font-mono">
                                  <span>{field.name}</span>
                                  <span
                                    className="px-1 py-0.2 rounded text-[10px]"
                                    style={{
                                      background: "var(--bg-elevated)",
                                      color: "var(--text-muted)",
                                    }}
                                  >
                                    {field.kind}
                                    {field.optional ? "?" : ""}
                                  </span>
                                </label>
                                {field.kind === "bool" && (
                                  <input
                                    type="checkbox"
                                    checked={Boolean(val)}
                                    onChange={(e) =>
                                      updateField(schema.pluginId, field.name, e.target.checked)
                                    }
                                    className="h-4 w-4 accent-current cursor-pointer"
                                  />
                                )}
                              </div>

                              {field.doc && (
                                <p className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                                  {field.doc}
                                </p>
                              )}

                              {field.kind === "uint" ||
                              field.kind === "int" ||
                              field.kind === "float" ? (
                                <input
                                  type="number"
                                  step={field.kind === "float" ? "0.05" : "1"}
                                  value={val === null || val === undefined ? "" : String(val)}
                                  placeholder={
                                    field.defaultValue !== null && field.defaultValue !== undefined
                                      ? `默认: ${String(field.defaultValue)}`
                                      : "未设置"
                                  }
                                  onChange={(e) =>
                                    updateField(schema.pluginId, field.name, e.target.value)
                                  }
                                  className="w-full px-2.5 py-1.5 rounded-lg border text-[12px] font-mono bg-transparent"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                              ) : field.kind === "string_list" ? (
                                <textarea
                                  rows={2}
                                  value={
                                    Array.isArray(val)
                                      ? val.map(String).join("\n")
                                      : val
                                        ? String(val)
                                        : ""
                                  }
                                  placeholder="每行或逗号分隔一项"
                                  onChange={(e) =>
                                    updateField(schema.pluginId, field.name, e.target.value)
                                  }
                                  className="w-full px-2.5 py-1.5 rounded-lg border text-[12px] font-mono bg-transparent"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                              ) : field.kind === "object" ? (
                                <textarea
                                  rows={3}
                                  value={jsonTextDrafts[jsonKey] ?? ""}
                                  placeholder="JSON 数组或对象"
                                  onChange={(e) =>
                                    setJsonTextDrafts((prev) => ({
                                      ...prev,
                                      [jsonKey]: e.target.value,
                                    }))
                                  }
                                  className="w-full px-2.5 py-1.5 rounded-lg border text-[11.5px] font-mono bg-transparent"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                              ) : field.kind !== "bool" ? (
                                <input
                                  type="text"
                                  value={val === null || val === undefined ? "" : String(val)}
                                  placeholder={
                                    field.defaultValue !== null && field.defaultValue !== undefined
                                      ? `默认: ${String(field.defaultValue)}`
                                      : "留空使用默认路径/值"
                                  }
                                  onChange={(e) =>
                                    updateField(schema.pluginId, field.name, e.target.value)
                                  }
                                  className="w-full px-2.5 py-1.5 rounded-lg border text-[12px] font-mono bg-transparent"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                              ) : null}
                            </div>
                          );
                        })}

                        <div className="flex justify-end pt-1">
                          <button
                            type="button"
                            disabled={isSaving}
                            onClick={() => void handleSave(schema)}
                            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-[12px] font-medium border transition-opacity disabled:opacity-50"
                            style={{
                              borderColor: "var(--border-hairline)",
                              background: "var(--bg-elevated)",
                              color: "var(--text-primary)",
                            }}
                          >
                            {isSaving ? (
                              <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            ) : (
                              <Save className="w-3.5 h-3.5" />
                            )}
                            <span>保存并热重载</span>
                          </button>
                        </div>
                      </>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    );
  };

  return (
    <div className="space-y-3 pt-2 border-t" style={{ borderColor: "var(--border-hairline)" }}>
      <div
        className="flex items-center gap-1.5 text-[12px] font-medium"
        style={{ color: "var(--text-secondary)" }}
      >
        <SlidersHorizontal className="w-3.5 h-3.5" />
        <span>自动注册插件配置（Schema 驱动 · {configurableSchemas.length} 个可配插件）</span>
      </div>
      {renderSectionGroup("宿主控制面", "工作区外隔离", hostSchemas, FolderLock)}
      {renderSectionGroup("工作区与能力插件", "按需热重载", workspaceSchemas, FolderOpen)}
    </div>
  );
}
