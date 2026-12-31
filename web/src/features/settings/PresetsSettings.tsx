import { useMemo, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Field } from "@base-ui/react/field";
import { Form } from "@base-ui/react/form";
import { Input } from "@base-ui/react/input";
import { AnimatePresence, motion } from "motion/react";
import { Copy, Loader2, Plus, Sparkles, Trash2 } from "lucide-react";
import {
  createPreset,
  deletePreset,
  updatePreset,
} from "../../api/presets";
import type { PresetInfo, ToolInfo } from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import { isValidPresetId, suggestDuplicatePresetId } from "./presetForm";
import type { SettingsSectionDefinition } from "./settingsTypes";

interface PresetsSettingsProps {
  presets: PresetInfo[];
  availableTools: ToolInfo[];
  onPresetsChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

type FormMode = "closed" | "create" | "edit";

const INPUT_STYLE = {
  borderColor: "var(--border-strong)",
  background: "var(--bg-surface)",
  color: "var(--text-primary)",
} as const;

export function PresetsSettings({
  presets,
  availableTools,
  onPresetsChanged,
  onToast,
}: PresetsSettingsProps) {
  const { t } = useTranslation();
  const [mode, setMode] = useState<FormMode>("closed");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [presetId, setPresetId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [systemPrompt, setSystemPrompt] = useState("");
  const [tools, setTools] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const toolOptions = useMemo(() => {
    const options = availableTools.map((tool) => ({ ...tool }));
    const seen = new Set(options.map((tool) => tool.name));
    const addMissing = (toolName: string) => {
      if (!toolName || seen.has(toolName)) return;
      seen.add(toolName);
      options.push({ name: toolName, description: "" });
    };
    for (const preset of presets) {
      for (const toolName of preset.tools) addMissing(toolName);
    }
    for (const toolName of tools) addMissing(toolName);
    return options;
  }, [availableTools, presets, tools]);

  const closeForm = () => {
    setMode("closed");
    setEditingId(null);
    setPresetId("");
    setName("");
    setDescription("");
    setSystemPrompt("");
    setTools([]);
  };

  const openCreate = () => {
    if (mode === "create") {
      closeForm();
      return;
    }
    closeForm();
    setMode("create");
  };

  const openDuplicate = (preset: PresetInfo) => {
    closeForm();
    setMode("create");
    setPresetId(
      suggestDuplicatePresetId(
        preset.id,
        presets.map((item) => item.id),
      ),
    );
    setName(`${preset.name} (${t("presetCopySuffix")})`);
    setDescription(preset.description);
    setSystemPrompt(preset.system_prompt ?? "");
    setTools([...preset.tools]);
  };

  const openEdit = (preset: PresetInfo) => {
    if (mode === "edit" && editingId === preset.id) {
      closeForm();
      return;
    }
    closeForm();
    setMode("edit");
    setEditingId(preset.id);
    setPresetId(preset.id);
    setName(preset.name);
    setDescription(preset.description);
    setSystemPrompt(preset.system_prompt ?? "");
    setTools([...preset.tools]);
  };

  const toggleTool = (toolName: string) => {
    setTools((prev) =>
      prev.includes(toolName)
        ? prev.filter((item) => item !== toolName)
        : [...prev, toolName],
    );
  };

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || mode === "closed") return;
    const trimmedId = presetId.trim();
    const trimmedName = name.trim();
    if (mode === "create" && !isValidPresetId(trimmedId)) {
      onToast("error", t("presetIdInvalid"));
      return;
    }
    if (!trimmedName) {
      onToast("error", t("presetNameRequired"));
      return;
    }
    const payload = {
      name: trimmedName,
      description: description.trim(),
      system_prompt: systemPrompt.trim() || null,
      tools,
    };
    setSaving(true);
    try {
      if (mode === "edit" && editingId) {
        await updatePreset(editingId, payload);
      } else {
        await createPreset({ id: trimmedId, ...payload });
      }
      await onPresetsChanged();
      closeForm();
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (preset: PresetInfo) => {
    if (deletingId) return;
    setDeletingId(preset.id);
    try {
      await deletePreset(preset.id);
      setConfirmDeleteId(null);
      if (mode === "edit" && editingId === preset.id) {
        closeForm();
      }
      await onPresetsChanged();
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingId(null);
    }
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <span
          className="text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("configuredPresets")} ({presets.length})
        </span>
        <Button
          type="button"
          onClick={openCreate}
          className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
          style={{
            borderColor: "var(--border-strong)",
            background:
              mode === "create" ? "var(--bg-subtle)" : "var(--bg-surface)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("addPreset")}</span>
        </Button>
      </div>

      <AnimatePresence initial={false}>
        {mode !== "closed" && (
          <motion.div
            key={`preset-form-${mode}-${editingId ?? "new"}`}
            initial={{ opacity: 0, height: 0 }}
            animate={{ opacity: 1, height: "auto" }}
            exit={{ opacity: 0, height: 0 }}
            transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <Form
          onSubmit={(e) => void handleSubmit(e)}
          className="space-y-4 rounded-2xl border p-4"
          style={{
            borderColor: "var(--border-strong)",
            background: "var(--bg-subtle)",
          }}
        >
          <div className="text-[12.5px] font-semibold">
            {mode === "edit"
              ? t("editPreset", { id: editingId ?? "" })
              : t("createPreset")}
          </div>

          <div className="grid grid-cols-1 gap-x-4 gap-y-3 sm:grid-cols-2">
            <Field.Root
              className="space-y-1.5 text-[11px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              <Field.Label>{t("presetId")}</Field.Label>
              <Input
                value={presetId}
                onChange={(e) => setPresetId(e.target.value)}
                disabled={mode === "edit"}
                placeholder="my-preset"
                required={mode === "create"}
                className="h-9 w-full rounded-lg border px-3 font-mono text-[12.5px] outline-none disabled:opacity-60"
                style={INPUT_STYLE}
              />
              <Field.Description className="block text-[10.5px] font-normal leading-relaxed">
                {t("presetIdHint")}
              </Field.Description>
            </Field.Root>

            <Field.Root
              className="space-y-1.5 text-[11px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              <Field.Label>{t("displayName")}</Field.Label>
              <Input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("displayName")}
                required
                className="h-9 w-full rounded-lg border px-3 text-[12.5px] outline-none"
                style={INPUT_STYLE}
              />
            </Field.Root>

            <Field.Root
              className="space-y-1.5 text-[11px] font-medium sm:col-span-2"
              style={{ color: "var(--text-muted)" }}
            >
              <Field.Label>{t("presetDescription")}</Field.Label>
              <Input
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("presetDescriptionPlaceholder")}
                className="h-9 w-full rounded-lg border px-3 text-[12.5px] outline-none"
                style={INPUT_STYLE}
              />
            </Field.Root>

            <Field.Root
              className="space-y-1.5 text-[11px] font-medium sm:col-span-2"
              style={{ color: "var(--text-muted)" }}
            >
              <Field.Label>{t("presetSystemPrompt")}</Field.Label>
              <textarea
                value={systemPrompt}
                onChange={(e) => setSystemPrompt(e.target.value)}
                rows={4}
                placeholder={t("presetSystemPromptPlaceholder")}
                className="thin-scroll max-h-48 min-h-[88px] w-full resize-y rounded-lg border px-3 py-2 text-[12px] leading-relaxed outline-none placeholder:text-[var(--text-muted)]"
                style={INPUT_STYLE}
              />
              <Field.Description className="block text-[10.5px] font-normal leading-relaxed">
                {t("presetSystemPromptHint")}
              </Field.Description>
            </Field.Root>
          </div>

          <div
            className="space-y-2 border-t pt-3"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <div
              className="text-[11px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              {t("presetTools")}
            </div>
            {toolOptions.length === 0 ? (
              <div
                className="text-[11.5px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("presetToolsEmpty")}
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                {toolOptions.map((tool) => {
                  const checked = tools.includes(tool.name);
                  return (
                    <label
                      key={tool.name}
                      className="flex cursor-pointer items-start gap-2 rounded-lg border px-2.5 py-1.5 transition-colors"
                      style={{
                        borderColor: checked
                          ? "var(--accent-solid)"
                          : "var(--border-hairline)",
                        background: "var(--bg-surface)",
                      }}
                    >
                      <input
                        type="checkbox"
                        checked={checked}
                        onChange={() => toggleTool(tool.name)}
                        className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--accent-solid)]"
                      />
                      <span className="min-w-0 space-y-0.5">
                        <span
                          className="block font-mono text-[11.5px] font-medium"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {tool.name}
                        </span>
                        {tool.description && (
                          <span
                            className="block text-[10.5px] leading-snug"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {tool.description}
                          </span>
                        )}
                      </span>
                    </label>
                  );
                })}
              </div>
            )}
          </div>

          <div
            className="flex justify-end gap-2 border-t pt-4"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <Button
              type="button"
              onClick={closeForm}
              className="h-9 rounded-lg border px-4 text-[12.5px] font-medium hover:opacity-80"
              style={{
                borderColor: "var(--border-strong)",
                background: "var(--bg-surface)",
                color: "var(--text-secondary)",
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              type="submit"
              disabled={saving}
              className="h-9 rounded-lg px-4 text-[12.5px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
              style={{
                background: "var(--accent-solid)",
                color: "var(--accent-solid-text)",
              }}
            >
              {saving
                ? t("saving")
                : mode === "edit"
                  ? t("saveChanges")
                  : t("createPreset")}
            </Button>
          </div>
        </Form>
          </motion.div>
        )}
      </AnimatePresence>

      <div className="space-y-2">
        {presets.length === 0 && (
          <div
            className="rounded-xl border px-4 py-6 text-center text-[12.5px]"
            style={{
              borderColor: "var(--border-hairline)",
              color: "var(--text-muted)",
            }}
          >
            {t("noPresets")}
          </div>
        )}
        {presets.map((preset) => {
          const isEditing = mode === "edit" && editingId === preset.id;
          const isConfirmingDelete = confirmDeleteId === preset.id;
          const displayName = preset.name || preset.id;
          return (
            <div
              key={preset.id}
              className={`rounded-xl border transition-colors ${
                preset.builtin
                  ? ""
                  : "hover:border-[var(--border-strong)]"
              }`}
              style={{
                borderColor: isEditing
                  ? "var(--border-strong)"
                  : "var(--border-hairline)",
                background: "var(--bg-surface)",
              }}
            >
              <div className="flex items-start justify-between gap-2 px-3.5 py-2.5">
                {preset.builtin ? (
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium">
                        {displayName}
                      </span>
                      <span
                        className="shrink-0 font-mono text-[10.5px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {preset.id}
                      </span>
                      <span
                        className="shrink-0 text-[10.5px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        · {t("builtinBadge")}
                      </span>
                    </div>
                    {preset.description && (
                      <div
                        className="text-[11.5px] leading-snug"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        {preset.description}
                      </div>
                    )}
                    <div className="flex flex-wrap items-center gap-1 pt-0.5">
                      {preset.tools.length > 0 ? (
                        preset.tools.map((toolName) => (
                          <span
                            key={toolName}
                            className="rounded px-1 py-0.5 font-mono text-[10px]"
                            style={{
                              background: "var(--bg-subtle)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {toolName}
                          </span>
                        ))
                      ) : (
                        <span
                          className="text-[10.5px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {t("presetNoTools")}
                        </span>
                      )}
                    </div>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={() => openEdit(preset)}
                    className="min-w-0 flex-1 space-y-1 text-left outline-none"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium">
                        {displayName}
                      </span>
                      <span
                        className="shrink-0 font-mono text-[10.5px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {preset.id}
                      </span>
                    </div>
                    {preset.description && (
                      <div
                        className="text-[11.5px] leading-snug"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        {preset.description}
                      </div>
                    )}
                    <div className="flex flex-wrap items-center gap-1 pt-0.5">
                      {preset.tools.length > 0 ? (
                        preset.tools.map((toolName) => (
                          <span
                            key={toolName}
                            className="rounded px-1 py-0.5 font-mono text-[10px]"
                            style={{
                              background: "var(--bg-subtle)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {toolName}
                          </span>
                        ))
                      ) : (
                        <span
                          className="text-[10.5px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {t("presetNoTools")}
                        </span>
                      )}
                    </div>
                  </button>
                )}
                <div className="flex shrink-0 items-center gap-1">
                  {preset.builtin ? (
                    <Button
                      type="button"
                      onClick={() => openDuplicate(preset)}
                      aria-label={t("duplicatePresetNamed", {
                        name: displayName,
                      })}
                      className="inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-opacity hover:opacity-80"
                      style={{
                        borderColor: "var(--border-strong)",
                        background: "var(--bg-surface)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      <Copy className="h-3 w-3" />
                      <span>{t("duplicatePreset")}</span>
                    </Button>
                  ) : isConfirmingDelete ? (
                    <>
                      <Button
                        type="button"
                        disabled={deletingId === preset.id}
                        onClick={() => void handleDelete(preset)}
                        className="inline-flex h-7 items-center gap-1 rounded-lg px-2 text-[11px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-40"
                        style={{ background: "var(--status-error)" }}
                      >
                        {deletingId === preset.id && (
                          <Loader2 className="h-3 w-3 animate-spin" />
                        )}
                        <span>{t("confirmDelete")}</span>
                      </Button>
                      <Button
                        type="button"
                        disabled={deletingId === preset.id}
                        onClick={() => setConfirmDeleteId(null)}
                        className="inline-flex h-7 items-center rounded-lg border px-2 text-[11px] font-medium transition-opacity hover:opacity-80"
                        style={{
                          borderColor: "var(--border-strong)",
                          background: "var(--bg-surface)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t("cancel")}
                      </Button>
                    </>
                  ) : (
                    <Button
                      type="button"
                      disabled={deletingId === preset.id}
                      onClick={() => setConfirmDeleteId(preset.id)}
                      aria-label={t("deletePresetNamed", {
                        name: displayName,
                      })}
                      className="bui-icon-btn flex h-7 w-7 items-center justify-center hover:text-red-500 disabled:opacity-40"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  )}
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

export const presetsSettingsSection: SettingsSectionDefinition = {
  id: "presets",
  labelKey: "presetsTab",
  Icon: Sparkles,
  panelClassName: "space-y-3",
  render: (ctx) => (
    <PresetsSettings
      presets={ctx.presets}
      availableTools={ctx.availableTools}
      onPresetsChanged={ctx.onPresetsChanged}
      onToast={ctx.onToast}
    />
  ),
};
