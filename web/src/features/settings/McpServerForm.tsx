import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Plus, Trash2 } from "lucide-react";
import type { McpServerConfig } from "../../api/types";
import { SelectField } from "../../components/ui/SelectField";
import {
  buildConfigFromDraft,
  createDraftFromConfig,
  createKeyValueRow,
  type KeyValueRow,
  type McpFormDraft,
} from "./mcpForm";

interface McpServerFormProps {
  editingServer: McpServerConfig | null;
  saving: boolean;
  onSave: (config: McpServerConfig) => Promise<boolean>;
  onCancel: () => void;
}

const INPUT_CLASS =
  "h-8 w-full min-w-0 rounded-lg border px-2.5 text-[12px] outline-none disabled:opacity-55";

const INPUT_STYLE = {
  backgroundColor: "var(--bg-canvas)",
  borderColor: "var(--border-strong)",
  color: "var(--text-primary)",
} as const;

function KeyValueEditor({
  label,
  rows,
  keyPlaceholder,
  valuePlaceholder,
  addLabel,
  onChange,
}: {
  label: string;
  rows: KeyValueRow[];
  keyPlaceholder: string;
  valuePlaceholder: string;
  addLabel: string;
  onChange: (next: KeyValueRow[]) => void;
}) {
  const { t } = useTranslation();

  const updateRow = (index: number, field: "key" | "value", value: string) => {
    onChange(
      rows.map((row, i) => (i === index ? { ...row, [field]: value } : row)),
    );
  };

  const removeRow = (index: number) => {
    onChange(rows.filter((_, i) => i !== index));
  };

  const addRow = () => {
    onChange([...rows, createKeyValueRow()]);
  };

  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between gap-2">
        <span
          className="text-[11.5px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {label}
        </span>
        <Button
          type="button"
          onClick={addRow}
          className="inline-flex h-6 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
          style={{
            borderColor: "var(--border-hairline)",
            color: "var(--text-secondary)",
          }}
        >
          <Plus className="h-3 w-3" />
          <span>{addLabel}</span>
        </Button>
      </div>

      {rows.length > 0 && (
        <div className="space-y-1.5">
          {rows.map((row, index) => (
            <div key={row.id} className="flex items-center gap-1.5">
              <input
                type="text"
                value={row.key}
                onChange={(e) => updateRow(index, "key", e.target.value)}
                placeholder={keyPlaceholder}
                className={`${INPUT_CLASS} flex-1 font-mono`}
                style={INPUT_STYLE}
              />
              <input
                type="text"
                value={row.value}
                onChange={(e) => updateRow(index, "value", e.target.value)}
                placeholder={valuePlaceholder}
                className={`${INPUT_CLASS} flex-[1.4] font-mono`}
                style={INPUT_STYLE}
              />
              <Button
                type="button"
                onClick={() => removeRow(index)}
                aria-label={t("remove")}
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg transition-colors hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function McpServerForm({
  editingServer,
  saving,
  onSave,
  onCancel,
}: McpServerFormProps) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<McpFormDraft>(() =>
    createDraftFromConfig(editingServer),
  );
  const isEditing = editingServer !== null;

  const canSubmit =
    !saving &&
    draft.id.trim().length > 0 &&
    (draft.transportType === "stdio"
      ? draft.command.trim().length > 0
      : draft.url.trim().length > 0);

  const handleSubmit = async () => {
    if (!canSubmit) return;
    const config = buildConfigFromDraft(
      draft,
      editingServer ? editingServer.enabled : true,
    );
    const ok = await onSave(config);
    if (ok) {
      onCancel();
    }
  };

  return (
    <div className="space-y-3">
      {!isEditing && (
        <h4
          className="text-[13px] font-semibold"
          style={{ color: "var(--text-primary)" }}
        >
          {t("mcpAddTitle")}
        </h4>
      )}

      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <input
          type="text"
          value={draft.id}
          disabled={isEditing}
          onChange={(e) => setDraft((prev) => ({ ...prev, id: e.target.value }))}
          placeholder={t("mcpIdPlaceholder")}
          className={`${INPUT_CLASS} font-mono`}
          style={INPUT_STYLE}
        />
        <input
          type="text"
          value={draft.description}
          onChange={(e) =>
            setDraft((prev) => ({ ...prev, description: e.target.value }))
          }
          placeholder={t("mcpDescPlaceholder")}
          className={INPUT_CLASS}
          style={INPUT_STYLE}
        />
        <SelectField
          value={draft.transportType}
          options={[
            { value: "stdio", label: "stdio" },
            { value: "http", label: "Streamable HTTP" },
          ]}
          onValueChange={(value) =>
            setDraft((prev) => ({ ...prev, transportType: value }))
          }
          className="w-full"
        />
        <SelectField
          value={draft.toolLoading}
          options={[
            { value: "on_demand", label: t("mcpLoadingOnDemand") },
            { value: "eager", label: t("mcpLoadingEager") },
          ]}
          onValueChange={(value) =>
            setDraft((prev) => ({ ...prev, toolLoading: value }))
          }
          className="w-full"
        />
      </div>

      {draft.transportType === "stdio" ? (
        <div className="space-y-2.5">
          <input
            type="text"
            value={draft.command}
            onChange={(e) =>
              setDraft((prev) => ({ ...prev, command: e.target.value }))
            }
            placeholder={t("mcpCommandPlaceholder")}
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
          <textarea
            rows={3}
            value={draft.argsText}
            onChange={(e) =>
              setDraft((prev) => ({ ...prev, argsText: e.target.value }))
            }
            placeholder={t("mcpArgsPlaceholder")}
            className="w-full rounded-lg border p-2.5 font-mono text-[12px] outline-none"
            style={INPUT_STYLE}
          />
          <input
            type="text"
            value={draft.cwd}
            onChange={(e) =>
              setDraft((prev) => ({ ...prev, cwd: e.target.value }))
            }
            placeholder={t("mcpCwdPlaceholder")}
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
          <KeyValueEditor
            label={t("mcpEnvLabel")}
            rows={draft.envRows}
            keyPlaceholder={t("mcpEnvKeyPlaceholder")}
            valuePlaceholder={t("mcpEnvValuePlaceholder")}
            addLabel={t("mcpAddEnv")}
            onChange={(envRows) => setDraft((prev) => ({ ...prev, envRows }))}
          />
        </div>
      ) : (
        <div className="space-y-2.5">
          <div className="grid gap-2.5 sm:grid-cols-2">
            <input
              type="text"
              value={draft.url}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, url: e.target.value }))
              }
              placeholder={t("mcpUrlPlaceholder")}
              className={`${INPUT_CLASS} font-mono`}
              style={INPUT_STYLE}
            />
            <input
              type="text"
              value={draft.credentialId}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, credentialId: e.target.value }))
              }
              placeholder={t("mcpCredentialPlaceholder")}
              className={`${INPUT_CLASS} font-mono`}
              style={INPUT_STYLE}
            />
          </div>
          <KeyValueEditor
            label={t("mcpHeadersLabel")}
            rows={draft.headerRows}
            keyPlaceholder={t("mcpHeaderKeyPlaceholder")}
            valuePlaceholder={t("mcpHeaderValuePlaceholder")}
            addLabel={t("mcpAddHeader")}
            onChange={(headerRows) =>
              setDraft((prev) => ({ ...prev, headerRows }))
            }
          />
        </div>
      )}

      {/* Timeouts */}
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <label className="space-y-1">
          <span
            className="block text-[11px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("mcpStartupTimeoutLabel")}
          </span>
          <input
            type="number"
            min={1000}
            step={1000}
            value={draft.startupTimeoutMs}
            onChange={(e) =>
              setDraft((prev) => ({
                ...prev,
                startupTimeoutMs: e.target.value,
              }))
            }
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
        </label>
        <label className="space-y-1">
          <span
            className="block text-[11px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("mcpCallTimeoutLabel")}
          </span>
          <input
            type="number"
            min={1000}
            step={1000}
            value={draft.callTimeoutMs}
            onChange={(e) =>
              setDraft((prev) => ({ ...prev, callTimeoutMs: e.target.value }))
            }
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
        </label>
      </div>

      <div className="flex items-center justify-end gap-2 pt-1">
        <Button
          type="button"
          disabled={saving}
          onClick={onCancel}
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
          disabled={!canSubmit}
          onClick={() => void handleSubmit()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-[12px] font-medium disabled:opacity-50"
          style={{
            backgroundColor: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          {!isEditing && <Plus className="h-3.5 w-3.5" />}
          <span>{isEditing ? t("saveChanges") : t("mcpAddButton")}</span>
        </Button>
      </div>
    </div>
  );
}
