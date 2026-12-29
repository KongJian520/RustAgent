import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { Accordion } from "@base-ui/react/accordion";
import { Button } from "@base-ui/react/button";
import { Dialog } from "@base-ui/react/dialog";
import { Field } from "@base-ui/react/field";
import { Form } from "@base-ui/react/form";
import { Input } from "@base-ui/react/input";
import { NumberField } from "@base-ui/react/number-field";
import { PasswordFieldPreview as PasswordField } from "@base-ui/react/password-field";
import { Select } from "@base-ui/react/select";
import { Tabs } from "@base-ui/react/tabs";
import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";
import { Tooltip } from "@base-ui/react/tooltip";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  ChevronDown,
  Cpu,
  Eye,
  EyeOff,
  Image as ImageIcon,
  Languages,
  Loader2,
  Lock,
  Moon,
  Plus,
  SlidersHorizontal,
  Sparkles,
  Sun,
  Trash2,
  X,
} from "lucide-react";
import { setCredential } from "../../api/credentials";
import {
  createProvider,
  deleteProvider,
  discoverModels,
  discoverProviderModels,
  updateProvider,
} from "../../api/providers";
import type {
  DiscoveredModelInfo,
  ModelDescriptor,
  PresetInfo,
  ProviderResponse,
  ToolInfo,
} from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import { ScrollPane } from "../../components/ui/ScrollPane";
import { PresetsSettings } from "./PresetsSettings";
import { WorkspacePolicySettings } from "./WorkspacePolicySettings";

interface SettingsDialogProps {
  open: boolean;
  providers: ProviderResponse[];
  presets: PresetInfo[];
  availableTools: ToolInfo[];
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
  authRequired?: boolean;
  onLock?: () => Promise<void>;
  onClose: () => void;
  onProvidersChanged: () => Promise<void>;
  onPresetsChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

type SettingsTab = "general" | "providers" | "presets";

const SPRING_FAST = { type: "spring" as const, stiffness: 480, damping: 34 };

const CONTEXT_PRESETS = [64000, 128000, 200000, 1000000];
const OUTPUT_PRESETS = [4096, 8192, 16384, 32768, 65536];

function createModelDescriptor(
  id: string,
  meta?: DiscoveredModelInfo,
): ModelDescriptor {
  return {
    id,
    name: meta?.name?.trim() ? meta.name.trim() : id,
    enabled: true,
    context_window: meta?.context_window ?? null,
    max_output_tokens: meta?.max_output_tokens ?? null,
    input_modalities:
      meta?.input_modalities && meta.input_modalities.length > 0
        ? meta.input_modalities
        : ["text"],
  };
}

function formatTokenShort(value: number): string {
  if (value >= 1_000_000) {
    const m = value / 1_000_000;
    return Number.isInteger(m) ? `${m}M` : `${m.toFixed(1)}M`;
  }
  if (value >= 1000) {
    const k = value / 1000;
    return Number.isInteger(k) ? `${k}K` : `${k.toFixed(1)}K`;
  }
  return String(value);
}

export function SettingsDialog({
  open,
  providers,
  presets,
  availableTools,
  theme,
  onSetTheme,
  authRequired,
  onLock,
  onClose,
  onProvidersChanged,
  onPresetsChanged,
  onToast,
}: SettingsDialogProps) {
  const { t, i18n } = useTranslation();
  const [tab, setTab] = useState<SettingsTab>("general");

  // Provider form state — collapsed by default
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [providerId, setProviderId] = useState("");
  const [providerName, setProviderName] = useState("");
  const [protocol, setProtocol] = useState("openai_responses");
  const [baseUrl, setBaseUrl] = useState("https://api.openai.com/v1/");
  const [credentialId, setCredentialId] = useState("");
  const [inlineApiKey, setInlineApiKey] = useState("");
  const [showApiKey, setShowApiKey] = useState(false);
  const [existingDefaultModel, setExistingDefaultModel] = useState<
    string | null
  >(null);
  const [models, setModels] = useState<ModelDescriptor[]>([]);
  const [expandedModelId, setExpandedModelId] = useState<string | null>(null);
  const [discoveredModels, setDiscoveredModels] = useState<string[]>([]);
  const [discoveredDetails, setDiscoveredDetails] = useState<
    Record<string, DiscoveredModelInfo>
  >({});
  const [modelSearch, setModelSearch] = useState("");
  const [savingProvider, setSavingProvider] = useState(false);
  const [discovering, setDiscovering] = useState(false);

  const protocolOptions = [
    { value: "openai_responses", label: t("protocolResponses") },
    { value: "openai_chat", label: t("protocolChatShelved") },
    { value: "anthropic_messages", label: t("protocolAnthropicShelved") },
    { value: "gemini_generate_content", label: t("protocolGeminiShelved") },
  ];

  const resetProviderForm = () => {
    setEditingId(null);
    setProviderId("");
    setProviderName("");
    setProtocol("openai_responses");
    setBaseUrl("https://api.openai.com/v1/");
    setCredentialId("");
    setInlineApiKey("");
    setShowApiKey(false);
    setExistingDefaultModel(null);
    setModels([]);
    setExpandedModelId(null);
    setDiscoveredModels([]);
    setDiscoveredDetails({});
    setModelSearch("");
  };

  const openAddForm = () => {
    if (formOpen && !editingId) {
      setFormOpen(false);
      return;
    }
    resetProviderForm();
    setFormOpen(true);
  };

  const toggleEditProvider = (provider: ProviderResponse) => {
    if (editingId === provider.id && formOpen) {
      resetProviderForm();
      setFormOpen(false);
      return;
    }
    setEditingId(provider.id);
    setProviderId(provider.id);
    setProviderName(provider.name);
    setProtocol(provider.protocol);
    setBaseUrl(provider.base_url);
    setCredentialId(provider.credential_id ?? "");
    setInlineApiKey("");
    setShowApiKey(false);
    setExistingDefaultModel(provider.default_model ?? null);
    setModels(provider.models.map((m) => ({ ...m })));
    setExpandedModelId(null);
    setDiscoveredModels([]);
    setDiscoveredDetails({});
    setModelSearch("");
    setFormOpen(true);
  };

  const selectedModelIds = new Set(models.map((m) => m.id));

  const toggleModel = (id: string) => {
    const trimmed = id.trim();
    if (!trimmed) return;
    setModels((prev) => {
      if (prev.some((m) => m.id === trimmed)) {
        if (expandedModelId === trimmed) {
          setExpandedModelId(null);
        }
        return prev.filter((m) => m.id !== trimmed);
      }
      return [...prev, createModelDescriptor(trimmed, discoveredDetails[trimmed])];
    });
  };

  const updateModel = (
    id: string,
    patch: Partial<Pick<ModelDescriptor, "context_window" | "max_output_tokens" | "input_modalities">>,
  ) => {
    setModels((prev) =>
      prev.map((m) => (m.id === id ? { ...m, ...patch } : m)),
    );
  };

  const toggleImageModality = (model: ModelDescriptor) => {
    const current = model.input_modalities ?? ["text"];
    const hasImage = current.includes("image");
    const next = hasImage
      ? current.filter((m) => m !== "image")
      : [...new Set([...current, "image"])];
    updateModel(model.id, {
      input_modalities: next.length > 0 ? next : ["text"],
    });
  };

  const addModelFromSearch = () => {
    const trimmed = modelSearch.trim();
    if (!trimmed) return;
    if (!selectedModelIds.has(trimmed)) {
      setModels((prev) => [
        ...prev,
        createModelDescriptor(trimmed, discoveredDetails[trimmed]),
      ]);
    }
    setModelSearch("");
  };

  const normalizedQuery = modelSearch.trim().toLowerCase();
  const filteredDiscovered = discoveredModels.filter((id) =>
    normalizedQuery ? id.toLowerCase().includes(normalizedQuery) : true,
  );

  const handleSaveProvider = async (event: FormEvent) => {
    event.preventDefault();

    const trimmedProviderId = (editingId ?? providerId).trim();
    let resolvedCredId = credentialId.trim();
    const trimmedApiKey = inlineApiKey.trim();

    if (!resolvedCredId && trimmedProviderId) {
      resolvedCredId = `${trimmedProviderId}-key`;
    }

    const normalizedModels = models
      .map((m) => ({
        ...m,
        id: m.id.trim(),
        name: (m.name || m.id).trim(),
      }))
      .filter((m) => m.id.length > 0);

    if (normalizedModels.length === 0) {
      onToast("error", t("needOneModel"));
      return;
    }

    const resolvedDefaultModel =
      existingDefaultModel &&
      normalizedModels.some((m) => m.id === existingDefaultModel)
        ? existingDefaultModel
        : normalizedModels[0].id;

    setSavingProvider(true);
    try {
      if (trimmedApiKey) {
        if (!resolvedCredId) {
          resolvedCredId = `${trimmedProviderId}-key`;
        }
        await setCredential(resolvedCredId, { value: trimmedApiKey });
        setInlineApiKey("");
        setCredentialId(resolvedCredId);
      }

      const payload = {
        name: providerName.trim(),
        protocol,
        base_url: baseUrl.trim(),
        credential_id: resolvedCredId || null,
        default_model: resolvedDefaultModel,
        models: normalizedModels,
      };

      if (editingId) {
        await updateProvider(editingId, payload);
      } else {
        await createProvider({ id: trimmedProviderId, ...payload });
      }
      await onProvidersChanged();
      resetProviderForm();
      setFormOpen(false);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSavingProvider(false);
    }
  };

  const handleDiscoverModels = async () => {
    const trimmedUrl = baseUrl.trim();
    if (!trimmedUrl) {
      onToast("error", t("needBaseUrl"));
      return;
    }
    const trimmedCredId = credentialId.trim();
    const trimmedApiKey = inlineApiKey.trim();
    const savedProvider = editingId
      ? providers.find((p) => p.id === editingId)
      : undefined;
    const useSavedProvider =
      savedProvider != null &&
      !trimmedApiKey &&
      savedProvider.protocol === protocol &&
      savedProvider.base_url.trim() === trimmedUrl &&
      (savedProvider.credential_id ?? "") === trimmedCredId;

    setDiscovering(true);
    try {
      const result = useSavedProvider
        ? await discoverProviderModels(savedProvider.id)
        : await discoverModels({
            protocol,
            base_url: trimmedUrl,
            api_key: trimmedApiKey || null,
          });
      if (result.models.length === 0) {
        onToast("info", t("noModelsReturned"));
        return;
      }
      setDiscoveredModels(result.models);
      const detailMap: Record<string, DiscoveredModelInfo> = {};
      let metaCount = 0;
      for (const item of result.details ?? []) {
        detailMap[item.id] = item;
        if (
          item.context_window != null ||
          item.max_output_tokens != null ||
          (item.input_modalities?.length ?? 0) > 0
        ) {
          metaCount += 1;
        }
      }
      setDiscoveredDetails(detailMap);
      if (metaCount > 0) {
        setModels((prev) =>
          prev.map((m) => {
            const meta = detailMap[m.id];
            if (!meta) return m;
            const currentModalities = m.input_modalities ?? ["text"];
            const shouldFillModalities =
              currentModalities.length === 1 &&
              currentModalities[0] === "text" &&
              meta.input_modalities != null &&
              meta.input_modalities.length > 0;
            return {
              ...m,
              context_window: m.context_window ?? meta.context_window ?? null,
              max_output_tokens:
                m.max_output_tokens ?? meta.max_output_tokens ?? null,
              input_modalities: shouldFillModalities
                ? meta.input_modalities!
                : m.input_modalities,
            };
          }),
        );
        onToast(
          "success",
          t("discoveredWithMetaCount", {
            count: result.models.length,
            metaCount,
          }),
        );
      } else {
        onToast(
          "success",
          t("discoveredCount", { count: result.models.length }),
        );
      }
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleDeleteProvider = async (id: string) => {
    try {
      await deleteProvider(id);
      await onProvidersChanged();
      if (editingId === id) {
        resetProviderForm();
        setFormOpen(false);
      }
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const renderProviderForm = () => (
    <Form
      onSubmit={(e) => void handleSaveProvider(e)}
      className="space-y-4 rounded-2xl border p-4"
      style={{
        borderColor: "var(--border-strong)",
        background: "var(--bg-subtle)",
      }}
    >
      {editingId && (
        <div className="text-[12.5px] font-semibold">
          {t("editProvider", { id: editingId })}
        </div>
      )}

      <div className="grid grid-cols-1 gap-x-4 gap-y-3 sm:grid-cols-2">
        <Field.Root
          className="space-y-1.5 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <Field.Label>{t("providerId")}</Field.Label>
          <Input
            value={providerId}
            onChange={(e) => setProviderId(e.target.value)}
            disabled={editingId !== null}
            placeholder="acme-gateway"
            required
            className="h-9 w-full rounded-lg border px-3 font-mono text-[12.5px] outline-none disabled:opacity-60"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
          <Field.Description className="block text-[10.5px] font-normal leading-relaxed">
            {t("providerIdHint")}
          </Field.Description>
        </Field.Root>
        <Field.Root
          className="space-y-1.5 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <Field.Label>{t("displayName")}</Field.Label>
          <Input
            value={providerName}
            onChange={(e) => setProviderName(e.target.value)}
            placeholder={t("displayName")}
            required
            className="h-9 w-full rounded-lg border px-3 text-[12.5px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
        </Field.Root>
        <Field.Root
          className="space-y-1.5 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <Field.Label>{t("protocol")}</Field.Label>
          <Select.Root
            value={protocol}
            onValueChange={(value) => {
              if (typeof value === "string") {
                setProtocol(value);
              }
            }}
          >
            <Select.Trigger
              className="flex h-9 w-full items-center justify-between rounded-lg border px-3 text-[12.5px] outline-none"
              style={{
                borderColor: "var(--border-strong)",
                background: "var(--bg-surface)",
                color: "var(--text-primary)",
              }}
            >
              <Select.Value>
                {(value) =>
                  protocolOptions.find((item) => item.value === value)?.label ??
                  String(value ?? "")
                }
              </Select.Value>
              <Select.Icon>
                <ChevronDown className="h-3.5 w-3.5 opacity-65" />
              </Select.Icon>
            </Select.Trigger>
            <Select.Portal>
              <Select.Positioner sideOffset={4} className="z-[90]">
                <Select.Popup className="popover-surface max-h-72 overflow-y-auto rounded-lg p-1">
                  <Select.List>
                    {protocolOptions.map((item) => (
                      <Select.Item
                        key={item.value}
                        value={item.value}
                        className="flex cursor-default items-center justify-between gap-2 rounded-md px-2 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                        style={{ color: "var(--text-primary)" }}
                      >
                        <Select.ItemText>{item.label}</Select.ItemText>
                        <Select.ItemIndicator>
                          <Check
                            className="h-3.5 w-3.5"
                            style={{ color: "var(--status-run)" }}
                          />
                        </Select.ItemIndicator>
                      </Select.Item>
                    ))}
                  </Select.List>
                </Select.Popup>
              </Select.Positioner>
            </Select.Portal>
          </Select.Root>
        </Field.Root>
        <Field.Root
          className="space-y-1.5 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <Field.Label>{t("baseUrl")}</Field.Label>
          <Input
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
            placeholder="https://gateway.example/v1"
            required
            className="h-9 w-full rounded-lg border px-3 font-mono text-[12.5px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
        </Field.Root>

        <div className="space-y-1.5 sm:col-span-2">
          <Field.Root
            className="space-y-1.5 text-[11px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            <Field.Label>{t("apiKeyLabel")}</Field.Label>
            <PasswordField.Root
              revealed={showApiKey}
              onRevealedChange={setShowApiKey}
            >
              <PasswordField.Group
                className="flex h-9 items-center rounded-lg border px-3"
                style={{
                  borderColor: "var(--border-strong)",
                  background: "var(--bg-surface)",
                }}
              >
                <PasswordField.Input
                  autoComplete="off"
                  value={inlineApiKey}
                  onChange={(e) => setInlineApiKey(e.target.value)}
                  placeholder={t("apiKeyPlaceholder")}
                  className="w-full bg-transparent font-mono text-[12.5px] outline-none"
                  style={{ color: "var(--text-primary)" }}
                />
                <PasswordField.Toggle
                  className="shrink-0 p-0.5 opacity-70 hover:opacity-100"
                  aria-label={t("apiKeyToggle")}
                >
                  <PasswordField.ToggleIndicator match="off">
                    <Eye className="h-3.5 w-3.5" />
                  </PasswordField.ToggleIndicator>
                  <PasswordField.ToggleIndicator match="on">
                    <EyeOff className="h-3.5 w-3.5" />
                  </PasswordField.ToggleIndicator>
                </PasswordField.Toggle>
              </PasswordField.Group>
            </PasswordField.Root>
          </Field.Root>
        </div>
      </div>

      {/* Exact V1 ProvidersTab models section with expandable options */}
      <div
        className="space-y-2.5 border-t pt-4"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center justify-between gap-2">
          <span
            className="text-[12.5px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {t("models")}
          </span>
          <Button
            type="button"
            disabled={discovering || !baseUrl.trim()}
            onClick={() => void handleDiscoverModels()}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-[11.5px] font-medium hover:opacity-80 disabled:opacity-40"
            style={{
              borderColor: "var(--border-strong)",
              color: "var(--text-secondary)",
              background: "var(--bg-surface)",
            }}
          >
            {discovering ? (
              <Loader2 className="h-3 w-3 animate-spin" />
            ) : (
              <Sparkles className="h-3 w-3" />
            )}
            <span>{discovering ? t("discovering") : t("autoDiscover")}</span>
          </Button>
        </div>

        {models.length > 0 && (
          <ScrollPane
            className="w-full"
            viewportClassName="max-h-56 overflow-y-auto pr-0.5"
            contentClassName="space-y-1.5"
          >
            <Accordion.Root
              value={expandedModelId ? [expandedModelId] : []}
              onValueChange={(values) => {
                const first = values[0];
                setExpandedModelId(typeof first === "string" ? first : null);
              }}
              className="space-y-1.5"
            >
              {models.map((m) => {
                const isModelOpen = expandedModelId === m.id;
                const discoveredMeta = discoveredDetails[m.id];
                const hasDiscoveredMeta = Boolean(
                  discoveredMeta &&
                    (discoveredMeta.context_window != null ||
                      discoveredMeta.max_output_tokens != null ||
                      (discoveredMeta.input_modalities?.length ?? 0) > 0),
                );
                const hasImage = (m.input_modalities ?? ["text"]).includes(
                  "image",
                );
                const hasConflict =
                  m.context_window !== null &&
                  m.max_output_tokens !== null &&
                  m.max_output_tokens > m.context_window;

                return (
                  <div key={m.id}>
                    <Accordion.Item
                      value={m.id}
                      className="overflow-hidden rounded-lg border transition-colors"
                      style={{
                        borderColor: isModelOpen
                          ? "var(--border-strong)"
                          : "var(--border-hairline)",
                        background: "var(--bg-surface)",
                      }}
                    >
                      <div className="flex items-center gap-1 pr-2">
                        <Accordion.Header className="min-w-0 flex-1">
                          <Accordion.Trigger
                            type="button"
                            className="flex w-full min-w-0 items-center justify-between gap-2 px-2.5 py-1.5 text-left outline-none transition-colors hover:bg-[var(--bg-hover)]"
                          >
                            <span className="flex min-w-0 items-center gap-1.5">
                              <ChevronDown
                                className="h-3.5 w-3.5 shrink-0 transition-transform duration-150"
                                style={{
                                  color: "var(--text-muted)",
                                  transform: isModelOpen
                                    ? "rotate(180deg)"
                                    : "rotate(0deg)",
                                }}
                              />
                              <span className="truncate font-mono text-[11.5px] font-medium">
                                {m.id}
                              </span>
                            </span>
                            <span className="flex shrink-0 items-center gap-1.5">
                              {m.context_window !== null && (
                                <span
                                  className="font-mono text-[10.5px] tabular-nums"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {formatTokenShort(m.context_window)}
                                </span>
                              )}
                              {m.max_output_tokens !== null && (
                                <span
                                  className="font-mono text-[10.5px] tabular-nums"
                                  style={{
                                    color: hasConflict
                                      ? "#b45309"
                                      : "var(--text-muted)",
                                  }}
                                >
                                  / {formatTokenShort(m.max_output_tokens)}
                                </span>
                              )}
                              {hasImage && (
                                <ImageIcon
                                  className="h-3 w-3 shrink-0"
                                  style={{ color: "var(--text-muted)" }}
                                  aria-label={t("imageModality")}
                                />
                              )}
                            </span>
                          </Accordion.Trigger>
                        </Accordion.Header>
                        <Button
                          type="button"
                          onClick={() => toggleModel(m.id)}
                          className="shrink-0 p-1 opacity-60 hover:opacity-100"
                          aria-label={t("removeModelLabel", { id: m.id })}
                        >
                          <X className="h-3.5 w-3.5" />
                        </Button>
                      </div>

                    <Accordion.Panel className="h-[var(--accordion-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
                      <div
                        className="space-y-2.5 border-t px-3 pb-3 pt-2.5"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-subtle)",
                        }}
                      >
                            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                              <Field.Root className="space-y-1">
                                <Field.Label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {t("contextWindowLabel")}
                                </Field.Label>
                                <NumberField.Root
                                  value={m.context_window}
                                  min={1}
                                  onValueChange={(value) =>
                                    updateModel(m.id, {
                                      context_window: value,
                                    })
                                  }
                                >
                                  <NumberField.Input
                                    placeholder={t(
                                      "contextWindowPlaceholder",
                                    )}
                                    className="h-7 w-full rounded-lg border px-2 font-mono text-[11.5px] outline-none"
                                    style={{
                                      borderColor: "var(--border-strong)",
                                      background: "var(--bg-surface)",
                                      color: "var(--text-primary)",
                                    }}
                                  />
                                </NumberField.Root>
                                <ToggleGroup
                                  value={
                                    m.context_window !== null &&
                                    CONTEXT_PRESETS.includes(m.context_window)
                                      ? [String(m.context_window)]
                                      : []
                                  }
                                  onValueChange={(values) => {
                                    const raw = values[0];
                                    updateModel(m.id, {
                                      context_window: raw ? Number(raw) : null,
                                    });
                                  }}
                                  className="flex flex-wrap gap-1"
                                >
                                  {CONTEXT_PRESETS.map((val) => (
                                    <Toggle
                                      key={val}
                                      value={String(val)}
                                      className="rounded border px-1.5 py-0.5 font-mono text-[10px]"
                                      style={{
                                        borderColor:
                                          m.context_window === val
                                            ? "var(--accent-solid)"
                                            : "var(--border-hairline)",
                                        background: "var(--bg-surface)",
                                        color: "var(--text-secondary)",
                                      }}
                                    >
                                      {formatTokenShort(val)}
                                    </Toggle>
                                  ))}
                                </ToggleGroup>
                              </Field.Root>

                              <Field.Root className="space-y-1">
                                <Field.Label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {t("maxOutputTokensLabel")}
                                </Field.Label>
                                <NumberField.Root
                                  value={m.max_output_tokens}
                                  min={1}
                                  onValueChange={(value) =>
                                    updateModel(m.id, {
                                      max_output_tokens: value,
                                    })
                                  }
                                >
                                  <NumberField.Input
                                    placeholder={t(
                                      "maxOutputTokensPlaceholder",
                                    )}
                                    className="h-7 w-full rounded-lg border px-2 font-mono text-[11.5px] outline-none"
                                    style={{
                                      borderColor: hasConflict
                                        ? "#b45309"
                                        : "var(--border-strong)",
                                      background: "var(--bg-surface)",
                                      color: "var(--text-primary)",
                                    }}
                                  />
                                </NumberField.Root>
                                <ToggleGroup
                                  value={
                                    m.max_output_tokens !== null &&
                                    OUTPUT_PRESETS.includes(m.max_output_tokens)
                                      ? [String(m.max_output_tokens)]
                                      : []
                                  }
                                  onValueChange={(values) => {
                                    const raw = values[0];
                                    updateModel(m.id, {
                                      max_output_tokens: raw
                                        ? Number(raw)
                                        : null,
                                    });
                                  }}
                                  className="flex flex-wrap gap-1"
                                >
                                  {OUTPUT_PRESETS.map((val) => (
                                    <Toggle
                                      key={val}
                                      value={String(val)}
                                      className="rounded border px-1.5 py-0.5 font-mono text-[10px]"
                                      style={{
                                        borderColor:
                                          m.max_output_tokens === val
                                            ? "var(--accent-solid)"
                                            : "var(--border-hairline)",
                                        background: "var(--bg-surface)",
                                        color: "var(--text-secondary)",
                                      }}
                                    >
                                      {formatTokenShort(val)}
                                    </Toggle>
                                  ))}
                                </ToggleGroup>
                              </Field.Root>
                            </div>

                            <div
                              className="flex flex-wrap items-center justify-between gap-2 border-t pt-2"
                              style={{ borderColor: "var(--border-hairline)" }}
                            >
                              <div className="flex items-center gap-2">
                                <span
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {t("inputModalities")}
                                </span>
                                <span
                                  className="select-none rounded-md border px-2 py-0.5 text-[10.5px] font-medium"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    background: "var(--bg-surface)",
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  {t("textModality")}
                                </span>
                                <Toggle
                                  pressed={hasImage}
                                  onPressedChange={() => toggleImageModality(m)}
                                  className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10.5px] font-medium transition-colors"
                                  style={{
                                    borderColor: hasImage
                                      ? "var(--accent-solid)"
                                      : "var(--border-hairline)",
                                    background: hasImage
                                      ? "var(--accent-solid)"
                                      : "var(--bg-surface)",
                                    color: hasImage
                                      ? "var(--accent-solid-text)"
                                      : "var(--text-muted)",
                                  }}
                                >
                                  <ImageIcon className="h-3 w-3" />
                                  <span>{t("imageModality")}</span>
                                </Toggle>
                              </div>
                              <div className="flex items-center gap-2.5">
                                {hasDiscoveredMeta && discoveredMeta && (
                                  <Button
                                    type="button"
                                    onClick={() =>
                                      updateModel(m.id, {
                                        context_window:
                                          discoveredMeta.context_window ??
                                          m.context_window,
                                        max_output_tokens:
                                          discoveredMeta.max_output_tokens ??
                                          m.max_output_tokens,
                                        input_modalities:
                                          discoveredMeta.input_modalities &&
                                          discoveredMeta.input_modalities
                                            .length > 0
                                            ? discoveredMeta.input_modalities
                                            : m.input_modalities,
                                      })
                                    }
                                    className="text-[10.5px] font-medium hover:opacity-80"
                                    style={{ color: "var(--text-secondary)" }}
                                  >
                                    {t("syncMetadata")}
                                  </Button>
                                )}
                                {(m.context_window !== null ||
                                  m.max_output_tokens !== null) && (
                                  <Button
                                    type="button"
                                    onClick={() =>
                                      updateModel(m.id, {
                                        context_window: null,
                                        max_output_tokens: null,
                                      })
                                    }
                                    className="text-[10.5px] hover:opacity-80"
                                    style={{ color: "var(--text-muted)" }}
                                  >
                                    {t("clearCapacityConfig")}
                                  </Button>
                                )}
                              </div>
                            </div>
                      </div>
                    </Accordion.Panel>
                  </Accordion.Item>
                </div>
                );
              })}
            </Accordion.Root>
          </ScrollPane>
        )}

        <div
          className="flex h-9 items-center gap-2 rounded-lg border px-3"
          style={{
            borderColor: "var(--border-strong)",
            background: "var(--bg-surface)",
          }}
        >
          <Plus
            className="h-4 w-4 shrink-0"
            style={{ color: "var(--text-muted)" }}
          />
          <Input
            type="text"
            value={modelSearch}
            aria-label={t("models")}
            onChange={(e) => setModelSearch(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addModelFromSearch();
              }
            }}
            placeholder={
              discoveredModels.length > 0
                ? t("modelSearchWithDiscovered", {
                    count: discoveredModels.length,
                  })
                : t("modelSearchPlaceholder")
            }
            className="w-full bg-transparent font-mono text-[12px] outline-none"
          />
          {modelSearch && (
            <Button
              type="button"
              onClick={() => setModelSearch("")}
              className="opacity-60 hover:opacity-100"
              aria-label={t("clearModelSearch")}
            >
              <X className="h-3.5 w-3.5" />
            </Button>
          )}
        </div>

        <AnimatePresence>
          {discoveredModels.length > 0 && (
            <motion.div
              initial={{ opacity: 0, height: 0 }}
              animate={{ opacity: 1, height: "auto" }}
              exit={{ opacity: 0, height: 0 }}
              transition={{ duration: 0.18 }}
              className="overflow-hidden"
            >
              <div
                className="rounded-xl border"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-surface)",
                }}
              >
                <ScrollPane
                  viewportClassName="max-h-36 overflow-y-auto p-2"
                  contentClassName="space-y-1.5"
                >
                <ToggleGroup
                  multiple
                  value={filteredDiscovered.filter((id) =>
                    selectedModelIds.has(id),
                  )}
                  onValueChange={(values) => {
                    const next = new Set(values);
                    for (const id of filteredDiscovered) {
                      if (selectedModelIds.has(id) !== next.has(id)) {
                        toggleModel(id);
                      }
                    }
                  }}
                  className="flex flex-wrap gap-1.5"
                >
                  {filteredDiscovered.map((m) => {
                    const enabled = selectedModelIds.has(m);
                    const meta = discoveredDetails[m];
                    const tooltipParts: string[] = [];
                    if (meta?.context_window != null) {
                      tooltipParts.push(
                        `ctx ${formatTokenShort(meta.context_window)}`,
                      );
                    }
                    if (meta?.max_output_tokens != null) {
                      tooltipParts.push(
                        `out ${formatTokenShort(meta.max_output_tokens)}`,
                      );
                    }
                    return (
                      <Tooltip.Root key={m}>
                        <Tooltip.Trigger
                          render={
                            <Toggle
                              value={m}
                              className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-mono text-[11px] transition-colors"
                              style={{
                                borderColor: enabled
                                  ? "var(--accent-solid)"
                                  : "var(--border-hairline)",
                                background: enabled
                                  ? "var(--accent-solid)"
                                  : "var(--bg-subtle)",
                                color: enabled
                                  ? "var(--accent-solid-text)"
                                  : "var(--text-secondary)",
                              }}
                            />
                          }
                        >
                          {enabled ? (
                            <Check className="h-3 w-3 shrink-0" />
                          ) : (
                            <Plus className="h-3 w-3 shrink-0 opacity-60" />
                          )}
                          <span>{m}</span>
                          {meta?.context_window != null && (
                            <span className="ml-0.5 text-[9.5px] opacity-75 tabular-nums">
                              {formatTokenShort(meta.context_window)}
                            </span>
                          )}
                        </Tooltip.Trigger>
                        <Tooltip.Portal>
                          <Tooltip.Positioner sideOffset={6} className="z-[90]">
                            <Tooltip.Popup className="popover-surface rounded-md px-2 py-1 text-[11px]">
                              {tooltipParts.length > 0
                                ? `${m} (${tooltipParts.join(" · ")})`
                                : m}
                            </Tooltip.Popup>
                          </Tooltip.Positioner>
                        </Tooltip.Portal>
                      </Tooltip.Root>
                    );
                  })}
                </ToggleGroup>
                {filteredDiscovered.length === 0 && (
                  <div
                    className="py-2 text-center text-[11.5px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {t("modelNoMatch", { query: modelSearch.trim() })}
                  </div>
                )}
                </ScrollPane>
              </div>
            </motion.div>
          )}
        </AnimatePresence>
      </div>

      <div
        className="flex justify-end gap-2 border-t pt-4"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <Button
          type="button"
          onClick={() => {
            resetProviderForm();
            setFormOpen(false);
          }}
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
          disabled={savingProvider}
          className="h-9 rounded-lg px-4 text-[12.5px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
          style={{
            background: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          {savingProvider
            ? t("saving")
            : editingId
              ? t("saveChanges")
              : t("createProvider")}
        </Button>
      </div>
    </Form>
  );

  return (
    <Dialog.Root
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="bui-dialog-backdrop z-50" />
        <Dialog.Popup className="bui-dialog-popup popover-surface z-50 h-[min(86vh,700px)] w-[min(94vw,800px)] overflow-hidden rounded-2xl outline-none">
          <Tabs.Root
            value={tab}
            onValueChange={(value) => {
              if (
                value === "general" ||
                value === "providers" ||
                value === "presets"
              ) {
                setTab(value);
              }
            }}
            className="flex h-full min-h-0 flex-col md:flex-row"
          >
          {/* V1 Left Navigation Rail */}
          <aside
            className="flex shrink-0 flex-col border-b p-3 md:w-[184px] md:border-b-0 md:border-r"
            style={{
              borderColor: "var(--border-hairline)",
              background: "var(--bg-rail)",
            }}
          >
            <div className="mb-2.5 hidden px-2.5 pb-1 pt-2 md:block">
              <Dialog.Title className="text-[14px] font-semibold tracking-tight">
                {t("settings")}
              </Dialog.Title>
              <div
                className="mt-0.5 text-[11px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("appName")}
              </div>
            </div>

              <ScrollPane
                orientation="horizontal"
                className="w-full min-w-0"
                viewportClassName="overflow-x-auto"
              >
              <Tabs.List
                className="flex flex-row gap-1 md:flex-col"
                aria-label={t("settings")}
              >
                {(
                  [
                    {
                      id: "general" as const,
                      label: t("generalTab"),
                      Icon: SlidersHorizontal,
                    },
                    {
                      id: "providers" as const,
                      label: t("providersTab"),
                      Icon: Cpu,
                    },
                    {
                      id: "presets" as const,
                      label: t("presetsTab"),
                      Icon: Sparkles,
                    },
                  ] as const
                ).map(({ id, label, Icon }) => {
                  const active = tab === id;
                  return (
                    <Tabs.Tab
                      key={id}
                      value={id}
                      className="relative flex h-9 shrink-0 items-center gap-2 rounded-lg px-2.5 text-[12.5px] font-medium transition-colors"
                      style={{
                        color: active
                          ? "var(--text-primary)"
                          : "var(--text-secondary)",
                      }}
                    >
                      {active && (
                        <motion.span
                          layoutId="settings-nav-active"
                          transition={SPRING_FAST}
                          className="absolute inset-0 rounded-lg border"
                          style={{
                            background: "var(--bg-surface)",
                            borderColor: "var(--border-hairline)",
                            boxShadow: "0 1px 2px rgba(0, 0, 0, 0.05)",
                          }}
                        />
                      )}
                      <Icon className="relative z-10 h-4 w-4 shrink-0" />
                      <span className="relative z-10 truncate">{label}</span>
                    </Tabs.Tab>
                  );
                })}
              </Tabs.List>
              </ScrollPane>
            </aside>

            {/* V1 Right Detail Area */}
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">
              <div
                className="flex shrink-0 items-center justify-between gap-3 border-b px-5 py-3.5"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <div className="min-w-0">
                  <div className="truncate text-[14.5px] font-semibold tracking-tight">
                    {tab === "general"
                      ? t("generalTab")
                      : tab === "providers"
                        ? t("providersTab")
                        : t("presetsTab")}
                  </div>
                </div>
                <Dialog.Close
                  className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center"
                  aria-label={t("close")}
                >
                  <X className="h-4 w-4" />
                </Dialog.Close>
              </div>

              <ScrollPane
                className="min-h-0 flex-1"
                viewportClassName="h-full overflow-y-auto px-5 py-4"
              >
                <Tabs.Panel value="general" className="space-y-4">
                      <div
                        className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-surface)",
                        }}
                      >
                        <div className="flex items-center gap-2.5">
                          <Languages
                            className="h-4 w-4"
                            style={{ color: "var(--text-secondary)" }}
                          />
                          <span className="text-[13px] font-medium">
                            {t("languageLabel")}
                          </span>
                        </div>
                        <Select.Root
                          value={(i18n.resolvedLanguage ?? "zh").startsWith("en") ? "en" : "zh"}
                          onValueChange={(value) => {
                            if (typeof value === "string") {
                              void i18n.changeLanguage(value);
                            }
                          }}
                        >
                          <Select.Trigger
                            aria-label={t("languageLabel")}
                            className="flex h-8 items-center justify-between gap-2 rounded-lg border px-2.5 text-[12.5px] outline-none"
                            style={{
                              borderColor: "var(--border-strong)",
                              background: "var(--bg-canvas)",
                              color: "var(--text-primary)",
                            }}
                          >
                            <Select.Value>
                              {(value) =>
                                value === "en" ? "English" : "简体中文"
                              }
                            </Select.Value>
                            <Select.Icon>
                              <ChevronDown className="h-3.5 w-3.5 opacity-65" />
                            </Select.Icon>
                          </Select.Trigger>
                          <Select.Portal>
                            <Select.Positioner sideOffset={4} className="z-[90]">
                              <Select.Popup className="popover-surface min-w-40 rounded-lg p-1">
                                <Select.List>
                                  {[
                                    { value: "zh", label: "简体中文" },
                                    { value: "en", label: "English" },
                                  ].map((option) => (
                                    <Select.Item
                                      key={option.value}
                                      value={option.value}
                                      className="flex cursor-default items-center justify-between gap-2 rounded-md px-2 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                                    >
                                      <Select.ItemText>
                                        {option.label}
                                      </Select.ItemText>
                                      <Select.ItemIndicator>
                                        <Check
                                          className="h-3.5 w-3.5"
                                          style={{ color: "var(--status-run)" }}
                                        />
                                      </Select.ItemIndicator>
                                    </Select.Item>
                                  ))}
                                </Select.List>
                              </Select.Popup>
                            </Select.Positioner>
                          </Select.Portal>
                        </Select.Root>
                      </div>

                      <div
                        className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
                        style={{
                          borderColor: "var(--border-hairline)",
                          background: "var(--bg-surface)",
                        }}
                      >
                        <div className="flex items-center gap-2.5">
                          {theme === "light" ? (
                            <Sun
                              className="h-4 w-4"
                              style={{ color: "var(--text-secondary)" }}
                            />
                          ) : (
                            <Moon
                              className="h-4 w-4"
                              style={{ color: "var(--text-secondary)" }}
                            />
                          )}
                          <span className="text-[13px] font-medium">
                            {t("themeLabel")}
                          </span>
                        </div>
                        <ToggleGroup
                          value={[theme]}
                          onValueChange={(values) => {
                            const next = values[0];
                            if (next === "light" || next === "dark") {
                              onSetTheme(next);
                            }
                          }}
                          className="flex gap-1 rounded-lg p-0.5"
                          style={{ background: "var(--bg-subtle)" }}
                        >
                          {(
                            [
                              { id: "light" as const, label: t("light"), Icon: Sun },
                              { id: "dark" as const, label: t("dark"), Icon: Moon },
                            ] as const
                          ).map(({ id, label, Icon }) => {
                            const active = theme === id;
                            return (
                              <Toggle
                                key={id}
                                value={id}
                                className="inline-flex items-center gap-1.5 rounded-md px-3 py-1 text-[12px] font-medium transition-colors"
                                style={{
                                  background: active
                                    ? "var(--bg-surface)"
                                    : "transparent",
                                  color: active
                                    ? "var(--text-primary)"
                                    : "var(--text-muted)",
                                  boxShadow: active
                                    ? "0 1px 2px rgba(0,0,0,0.06)"
                                    : "none",
                                }}
                              >
                                <Icon className="h-3.5 w-3.5" />
                                <span>{label}</span>
                              </Toggle>
                            );
                          })}
                        </ToggleGroup>
                      </div>
                      <WorkspacePolicySettings
                        open={open && tab === "general"}
                        onToast={onToast}
                      />
                      {authRequired && onLock && (
                        <div
                          className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
                          style={{
                            borderColor: "var(--border-hairline)",
                            background: "var(--bg-surface)",
                          }}
                        >
                          <div className="flex items-center gap-2.5">
                            <Lock
                              className="h-4 w-4"
                              style={{ color: "var(--text-secondary)" }}
                            />
                            <span className="text-[13px] font-medium">
                              {t("authSessionLockLabel")}
                            </span>
                          </div>
                          <Button
                            type="button"
                            onClick={() => {
                              onClose();
                              void onLock();
                            }}
                            className="h-8 rounded-lg border px-3 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
                            style={{
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          >
                            {t("authSessionLockButton")}
                          </Button>
                        </div>
                      )}
                </Tabs.Panel>
                <Tabs.Panel value="providers" className="space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="text-[12px] font-medium"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {t("configuredProviders")} ({providers.length})
                    </span>
                    <Button
                      type="button"
                      onClick={openAddForm}
                      className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors"
                      style={{
                        borderColor: "var(--border-strong)",
                        background:
                          formOpen && !editingId
                            ? "var(--bg-subtle)"
                            : "var(--bg-surface)",
                      }}
                    >
                      <Plus className="h-3.5 w-3.5" />
                      <span>{t("addProvider")}</span>
                    </Button>
                  </div>

                  <AnimatePresence initial={false}>
                    {formOpen && !editingId && (
                      <motion.div
                        key="add-provider-form"
                        initial={{ opacity: 0, height: 0 }}
                        animate={{ opacity: 1, height: "auto" }}
                        exit={{ opacity: 0, height: 0 }}
                        transition={{
                          duration: 0.18,
                          ease: [0.22, 1, 0.36, 1],
                        }}
                        className="overflow-hidden"
                      >
                        {renderProviderForm()}
                      </motion.div>
                    )}
                  </AnimatePresence>

                  <Accordion.Root
                    value={formOpen && editingId ? [editingId] : []}
                    onValueChange={(values) => {
                      const next = values[0];
                      if (typeof next === "string") {
                        const provider = providers.find(
                          (item) => item.id === next,
                        );
                        if (
                          provider &&
                          (editingId !== provider.id || !formOpen)
                        ) {
                          toggleEditProvider(provider);
                        }
                      } else if (editingId) {
                        resetProviderForm();
                        setFormOpen(false);
                      }
                    }}
                    className="space-y-2"
                  >
                    {providers.map((provider) => {
                      const isOpen = editingId === provider.id && formOpen;
                      return (
                        <div key={provider.id}>
                          <Accordion.Item
                            value={provider.id}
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
                                      transform: isOpen
                                        ? "rotate(180deg)"
                                        : "rotate(0deg)",
                                    }}
                                  />
                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-2">
                                      <span className="truncate text-[13px] font-medium">
                                        {provider.name}
                                      </span>
                                      <span
                                        className="shrink-0 font-mono text-[10.5px]"
                                        style={{ color: "var(--text-muted)" }}
                                      >
                                        {provider.protocol}
                                      </span>
                                    </div>
                                    <div
                                      className="mt-0.5 truncate font-mono text-[11px]"
                                      style={{ color: "var(--text-muted)" }}
                                    >
                                      {provider.models.length} models
                                    </div>
                                  </div>
                                </Accordion.Trigger>
                              </Accordion.Header>
                              <Button
                                type="button"
                                onClick={() =>
                                  void handleDeleteProvider(provider.id)
                                }
                                aria-label={t("delete")}
                                className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center hover:text-red-500"
                                style={{ color: "var(--text-muted)" }}
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </Button>
                            </div>

                            <Accordion.Panel className="h-[var(--accordion-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
                              <div
                                className="border-t p-3"
                                style={{
                                  borderColor: "var(--border-hairline)",
                                }}
                              >
                                {renderProviderForm()}
                              </div>
                            </Accordion.Panel>
                          </Accordion.Item>
                        </div>
                      );
                    })}

                    {providers.length === 0 && !formOpen && (
                      <div
                        className="rounded-xl border px-4 py-6 text-center text-[12.5px]"
                        style={{
                          borderColor: "var(--border-hairline)",
                          color: "var(--text-muted)",
                        }}
                      >
                        {t("noProvidersConfigured")}
                      </div>
                    )}
                  </Accordion.Root>
                </Tabs.Panel>
                <Tabs.Panel value="presets" className="space-y-3">
                  <PresetsSettings
                    presets={presets}
                    availableTools={availableTools}
                    onPresetsChanged={onPresetsChanged}
                    onToast={onToast}
                  />
                </Tabs.Panel>
              </ScrollPane>

              <div
                className="flex shrink-0 items-center justify-end border-t px-5 py-3"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-canvas)",
                }}
              >
                <Dialog.Close
                  className="h-8 rounded-lg border px-3.5 text-[12.5px] transition-colors hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  {t("close")}
                </Dialog.Close>
              </div>
              </div>
          </Tabs.Root>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
