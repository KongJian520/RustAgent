import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { Accordion } from "@base-ui/react/accordion";
import { Button } from "@base-ui/react/button";
import { Field } from "@base-ui/react/field";
import { Form } from "@base-ui/react/form";
import { Input } from "@base-ui/react/input";
import { NumberField } from "@base-ui/react/number-field";
import { PasswordFieldPreview as PasswordField } from "@base-ui/react/password-field";
import { Select } from "@base-ui/react/select";
import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";
import { Tooltip } from "@base-ui/react/tooltip";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  ChevronDown,
  Eye,
  EyeOff,
  Image as ImageIcon,
  Loader2,
  Plus,
  Sparkles,
  X,
} from "lucide-react";
import { setCredential } from "../../api/credentials";
import {
  createProvider,
  discoverModels,
  discoverProviderModels,
  updateProvider,
} from "../../api/providers";
import type {
  DiscoveredModelInfo,
  ModelDescriptor,
  ProviderResponse,
} from "../../api/types";
import { ScrollPane } from "../../components/ui/ScrollPane";
import type { ToastKind } from "../../components/ui/Toaster";

const CONTEXT_PRESETS = [64000, 128000, 200000, 1000000];
const OUTPUT_PRESETS = [4096, 8192, 16384, 32768, 65536];

function createModelDescriptor(
  id: string,
  meta?: DiscoveredModelInfo,
): ModelDescriptor {
  return {
    id,
    name: id,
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
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`;
  }
  if (value >= 1_000) {
    const k = value / 1_000;
    return `${Number.isInteger(k) ? k : k.toFixed(1)}K`;
  }
  return String(value);
}

interface ProviderFormProps {
  editingProvider: ProviderResponse | null;
  onSaved: () => Promise<void>;
  onCancel: () => void;
  onToast: (kind: ToastKind, message: string) => void;
}

export function ProviderForm({
  editingProvider,
  onSaved,
  onCancel,
  onToast,
}: ProviderFormProps) {
  const { t } = useTranslation();
  const editingId = editingProvider?.id ?? null;

  const [providerId, setProviderId] = useState(editingProvider?.id ?? "");
  const [providerName, setProviderName] = useState(editingProvider?.name ?? "");
  const [protocol, setProtocol] = useState(
    editingProvider?.protocol ?? "openai_responses",
  );
  const [baseUrl, setBaseUrl] = useState(
    editingProvider?.base_url ?? "https://api.openai.com/v1/",
  );
  const [credentialId, setCredentialId] = useState(
    editingProvider?.credential_id ?? "",
  );
  const [inlineApiKey, setInlineApiKey] = useState("");
  const [showApiKey, setShowApiKey] = useState(false);
  const [models, setModels] = useState<ModelDescriptor[]>(() =>
    editingProvider ? editingProvider.models.map((m) => ({ ...m })) : [],
  );
  const [expandedModelId, setExpandedModelId] = useState<string | null>(null);
  const [discoveredModels, setDiscoveredModels] = useState<string[]>([]);
  const [discoveredDetails, setDiscoveredDetails] = useState<
    Record<string, DiscoveredModelInfo>
  >({});
  const [modelSearch, setModelSearch] = useState("");
  const [savingProvider, setSavingProvider] = useState(false);
  const [discovering, setDiscovering] = useState(false);

  const existingDefaultModel = editingProvider?.default_model ?? null;

  const protocolOptions = [
    { value: "openai_responses", label: t("protocolResponses") },
    { value: "openai_chat", label: t("protocolChatShelved") },
    { value: "anthropic_messages", label: t("protocolAnthropicShelved") },
    { value: "gemini_generate_content", label: t("protocolGeminiShelved") },
  ];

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
      return [
        ...prev,
        createModelDescriptor(trimmed, discoveredDetails[trimmed]),
      ];
    });
  };

  const updateModel = (
    id: string,
    patch: Partial<
      Pick<
        ModelDescriptor,
        "context_window" | "max_output_tokens" | "input_modalities"
      >
    >,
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
      await onSaved();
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
    const useSavedProvider =
      editingProvider != null &&
      !trimmedApiKey &&
      editingProvider.protocol === protocol &&
      editingProvider.base_url.trim() === trimmedUrl &&
      (editingProvider.credential_id ?? "") === trimmedCredId;

    setDiscovering(true);
    try {
      const result = useSavedProvider
        ? await discoverProviderModels(editingProvider.id)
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

  return (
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

      {/* Models section with expandable per-model capacity & modality options */}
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
                                  placeholder={t("contextWindowPlaceholder")}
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
                                  placeholder={t("maxOutputTokensPlaceholder")}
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
                                    max_output_tokens: raw ? Number(raw) : null,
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
                                        discoveredMeta.input_modalities.length >
                                          0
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
                            <Tooltip.Positioner
                              sideOffset={6}
                              className="z-[90]"
                            >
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
          onClick={onCancel}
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
}
