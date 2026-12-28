import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "@base-ui/react/dialog";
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
  Moon,
  Plus,
  Search,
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
  updateProvider,
} from "../../api/providers";
import type {
  DiscoveredModelInfo,
  ModelDescriptor,
  ProviderResponse,
} from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";

interface SettingsDialogProps {
  open: boolean;
  providers: ProviderResponse[];
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
  onClose: () => void;
  onProvidersChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

type SettingsTab = "general" | "providers";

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

function looksLikeApiKey(value: string): boolean {
  const trimmed = value.trim();
  return trimmed.startsWith("sk-") || trimmed.length > 32;
}

export function SettingsDialog({
  open,
  providers,
  theme,
  onSetTheme,
  onClose,
  onProvidersChanged,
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

    if (looksLikeApiKey(resolvedCredId) && !trimmedApiKey) {
      onToast("error", t("apiKeyInCredIdHint"));
      return;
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
        onToast("success", t("providerUpdated", { id: editingId }));
      } else {
        await createProvider({ id: trimmedProviderId, ...payload });
        onToast("success", t("providerCreated", { id: trimmedProviderId }));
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

    if (looksLikeApiKey(trimmedCredId) && !trimmedApiKey) {
      onToast("error", t("apiKeyInCredIdHint"));
      return;
    }

    setDiscovering(true);
    try {
      const result = await discoverModels({
        protocol,
        base_url: trimmedUrl,
        credential_id: trimmedCredId || null,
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
      onToast("success", t("providerDeleted", { id }));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const renderProviderForm = () => (
    <form
      onSubmit={(e) => void handleSaveProvider(e)}
      className="space-y-3 rounded-xl border p-3.5"
      style={{
        borderColor: "var(--border-strong)",
        background: "var(--bg-subtle)",
      }}
    >
      <div className="flex items-center justify-between">
        <span className="text-[12.5px] font-semibold">
          {editingId ? t("editProvider", { id: editingId }) : t("addProvider")}
        </span>
        <button
          type="button"
          onClick={() => {
            resetProviderForm();
            setFormOpen(false);
          }}
          className="text-[11px] hover:opacity-80"
          style={{ color: "var(--text-muted)" }}
        >
          {t("cancel")}
        </button>
      </div>

      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <label
          className="space-y-1 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <span>{t("providerId")}</span>
          <input
            value={providerId}
            onChange={(e) => setProviderId(e.target.value)}
            disabled={editingId !== null}
            placeholder="openai"
            required
            className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none disabled:opacity-60"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
        </label>
        <label
          className="space-y-1 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <span>{t("displayName")}</span>
          <input
            value={providerName}
            onChange={(e) => setProviderName(e.target.value)}
            placeholder="OpenAI"
            required
            className="h-8 w-full rounded-lg border px-2.5 text-[12px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
        </label>
        <label
          className="space-y-1 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <span>{t("protocol")}</span>
          <select
            value={protocol}
            onChange={(e) => setProtocol(e.target.value)}
            className="h-8 w-full rounded-lg border px-2 text-[12px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          >
            {protocolOptions.map((item) => (
              <option key={item.value} value={item.value}>
                {item.label}
              </option>
            ))}
          </select>
        </label>
        <label
          className="space-y-1 text-[11px] font-medium"
          style={{ color: "var(--text-muted)" }}
        >
          <span>{t("credentialId")}</span>
          <input
            value={credentialId}
            onChange={(e) => setCredentialId(e.target.value)}
            placeholder="openai-key"
            className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
          <span className="block text-[10px] font-normal">
            {t("credentialIdHint")}
          </span>
        </label>

        <div className="space-y-1 sm:col-span-2">
          <label
            className="text-[11px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            {t("apiKeyLabel")}
          </label>
          <div
            className="flex h-8 items-center rounded-lg border px-2.5"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
            }}
          >
            <input
              type={showApiKey ? "text" : "password"}
              autoComplete="off"
              value={inlineApiKey}
              onChange={(e) => setInlineApiKey(e.target.value)}
              placeholder={t("apiKeyPlaceholder")}
              className="w-full bg-transparent font-mono text-[12px] outline-none"
              style={{ color: "var(--text-primary)" }}
            />
            <button
              type="button"
              onClick={() => setShowApiKey((v) => !v)}
              className="shrink-0 p-0.5 opacity-70 hover:opacity-100"
              aria-label={showApiKey ? "Hide API key" : "Show API key"}
            >
              {showApiKey ? (
                <EyeOff className="h-3.5 w-3.5" />
              ) : (
                <Eye className="h-3.5 w-3.5" />
              )}
            </button>
          </div>
        </div>

        <label
          className="space-y-1 text-[11px] font-medium sm:col-span-2"
          style={{ color: "var(--text-muted)" }}
        >
          <span>{t("baseUrl")}</span>
          <input
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
            placeholder="https://api.openai.com/v1/"
            required
            className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-surface)",
              color: "var(--text-primary)",
            }}
          />
        </label>
      </div>

      {/* Exact V1 ProvidersTab models section with expandable options */}
      <div className="space-y-2 pt-0.5">
        <div className="flex items-center justify-between gap-2">
          <label
            className="text-[11px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            {t("models")} ({models.length})
          </label>
          <motion.button
            type="button"
            whileTap={{ scale: 0.97 }}
            disabled={discovering || !baseUrl.trim()}
            onClick={() => void handleDiscoverModels()}
            className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11.5px] font-medium hover:opacity-80 disabled:opacity-40"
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
          </motion.button>
        </div>

        {models.length > 0 && (
          <div className="thin-scroll max-h-56 space-y-1.5 overflow-y-auto pr-0.5">
            <AnimatePresence initial={false}>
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
                  <motion.div
                    key={m.id}
                    layout
                    initial={{ opacity: 0, y: 4 }}
                    animate={{ opacity: 1, y: 0 }}
                    exit={{ opacity: 0, height: 0 }}
                    transition={{ duration: 0.14 }}
                    className="overflow-hidden rounded-lg border transition-colors"
                    style={{
                      borderColor: isModelOpen
                        ? "var(--border-strong)"
                        : "var(--border-hairline)",
                      background: "var(--bg-surface)",
                    }}
                  >
                    <div className="flex items-center justify-between gap-2 px-2.5 py-1.5">
                      <button
                        type="button"
                        onClick={() =>
                          setExpandedModelId(isModelOpen ? null : m.id)
                        }
                        className="flex min-w-0 flex-1 items-center gap-1.5 text-left outline-none"
                      >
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
                      </button>

                      <div className="flex shrink-0 items-center gap-1.5">
                        {m.context_window !== null && (
                          <span
                            className="rounded px-1.5 py-0.5 font-mono text-[10px] tabular-nums"
                            style={{
                              background: "var(--bg-subtle)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {formatTokenShort(m.context_window)} ctx
                          </span>
                        )}
                        {m.max_output_tokens !== null && (
                          <span
                            className="rounded px-1.5 py-0.5 font-mono text-[10px] tabular-nums"
                            style={{
                              background: "var(--bg-subtle)",
                              color: hasConflict
                                ? "#b45309"
                                : "var(--text-muted)",
                            }}
                          >
                            {formatTokenShort(m.max_output_tokens)} out
                          </span>
                        )}
                        {hasImage && (
                          <span
                            className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] font-medium"
                            style={{
                              background: "var(--bg-active)",
                              color: "var(--text-primary)",
                            }}
                          >
                            <ImageIcon className="h-2.5 w-2.5" />
                            <span>图像</span>
                          </span>
                        )}
                        <button
                          type="button"
                          onClick={() =>
                            setExpandedModelId(isModelOpen ? null : m.id)
                          }
                          className="rounded border px-1.5 py-0.5 text-[10.5px] transition-colors hover:opacity-90"
                          style={{
                            borderColor: isModelOpen
                              ? "var(--accent-solid)"
                              : "var(--border-hairline)",
                            background: isModelOpen
                              ? "var(--accent-solid)"
                              : "transparent",
                            color: isModelOpen
                              ? "var(--accent-solid-text)"
                              : "var(--text-muted)",
                          }}
                        >
                          选项
                        </button>
                        <button
                          type="button"
                          onClick={() => toggleModel(m.id)}
                          className="p-0.5 opacity-60 hover:opacity-100"
                          aria-label={t("removeModelLabel", { id: m.id })}
                        >
                          <X className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>

                    <AnimatePresence initial={false}>
                      {isModelOpen && (
                        <motion.div
                          initial={{ height: 0, opacity: 0 }}
                          animate={{ height: "auto", opacity: 1 }}
                          exit={{ height: 0, opacity: 0 }}
                          transition={{
                            duration: 0.16,
                            ease: [0.22, 1, 0.36, 1],
                          }}
                          className="overflow-hidden"
                        >
                          <div
                            className="space-y-2.5 border-t px-3 pb-3 pt-2.5"
                            style={{
                              borderColor: "var(--border-hairline)",
                              background: "var(--bg-subtle)",
                            }}
                          >
                            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                              <div className="space-y-1">
                                <label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  上下文窗口 (tokens)
                                </label>
                                <input
                                  type="number"
                                  min={1}
                                  value={m.context_window ?? ""}
                                  onChange={(e) => {
                                    const raw = e.target.value.trim();
                                    updateModel(m.id, {
                                      context_window: raw ? Number(raw) : null,
                                    });
                                  }}
                                  placeholder="默认 128K"
                                  className="h-7 w-full rounded-lg border px-2 font-mono text-[11.5px] outline-none"
                                  style={{
                                    borderColor: "var(--border-strong)",
                                    background: "var(--bg-surface)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                                <div className="flex flex-wrap gap-1">
                                  {CONTEXT_PRESETS.map((val) => (
                                    <button
                                      key={val}
                                      type="button"
                                      onClick={() =>
                                        updateModel(m.id, {
                                          context_window: val,
                                        })
                                      }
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
                                    </button>
                                  ))}
                                </div>
                              </div>

                              <div className="space-y-1">
                                <label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  最大输出 token 数
                                </label>
                                <input
                                  type="number"
                                  min={1}
                                  value={m.max_output_tokens ?? ""}
                                  onChange={(e) => {
                                    const raw = e.target.value.trim();
                                    updateModel(m.id, {
                                      max_output_tokens: raw
                                        ? Number(raw)
                                        : null,
                                    });
                                  }}
                                  placeholder="留空不限"
                                  className="h-7 w-full rounded-lg border px-2 font-mono text-[11.5px] outline-none"
                                  style={{
                                    borderColor: hasConflict
                                      ? "#b45309"
                                      : "var(--border-strong)",
                                    background: "var(--bg-surface)",
                                    color: "var(--text-primary)",
                                  }}
                                />
                                <div className="flex flex-wrap gap-1">
                                  {OUTPUT_PRESETS.map((val) => (
                                    <button
                                      key={val}
                                      type="button"
                                      onClick={() =>
                                        updateModel(m.id, {
                                          max_output_tokens: val,
                                        })
                                      }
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
                                    </button>
                                  ))}
                                </div>
                              </div>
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
                                  输入模态
                                </span>
                                <span
                                  className="select-none rounded-md border px-2 py-0.5 text-[10.5px] font-medium"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    background: "var(--bg-surface)",
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  文本
                                </span>
                                <button
                                  type="button"
                                  onClick={() => toggleImageModality(m)}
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
                                  <span>图像</span>
                                </button>
                              </div>
                              <div className="flex items-center gap-2.5">
                                {hasDiscoveredMeta && discoveredMeta && (
                                  <button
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
                                  </button>
                                )}
                                {(m.context_window !== null ||
                                  m.max_output_tokens !== null) && (
                                  <button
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
                                    清空容量配置
                                  </button>
                                )}
                              </div>
                            </div>
                          </div>
                        </motion.div>
                      )}
                    </AnimatePresence>
                  </motion.div>
                );
              })}
            </AnimatePresence>
          </div>
        )}

        <div
          className="flex h-8 items-center gap-2 rounded-lg border px-2.5"
          style={{
            borderColor: "var(--border-strong)",
            background: "var(--bg-surface)",
          }}
        >
          <Search
            className="h-3.5 w-3.5 shrink-0"
            style={{ color: "var(--text-muted)" }}
          />
          <input
            type="text"
            value={modelSearch}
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
            <button
              type="button"
              onClick={() => setModelSearch("")}
              className="opacity-60 hover:opacity-100"
            >
              <X className="h-3.5 w-3.5" />
            </button>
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
                className="thin-scroll max-h-36 space-y-1.5 overflow-y-auto rounded-xl border p-2"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-surface)",
                }}
              >
                <div className="flex flex-wrap gap-1.5">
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
                      <motion.button
                        key={m}
                        type="button"
                        whileTap={{ scale: 0.95 }}
                        onClick={() => toggleModel(m)}
                        title={
                          tooltipParts.length > 0
                            ? `${m} (${tooltipParts.join(" · ")})`
                            : m
                        }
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
                      </motion.button>
                    );
                  })}
                </div>
                {filteredDiscovered.length === 0 && (
                  <div
                    className="py-2 text-center text-[11.5px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {t("modelNoMatch", { query: modelSearch.trim() })}
                  </div>
                )}
              </div>
            </motion.div>
          )}
        </AnimatePresence>
      </div>

      <div className="flex justify-end pt-1">
        <motion.button
          type="submit"
          whileTap={{ scale: 0.97 }}
          disabled={savingProvider}
          className="h-8 rounded-lg px-4 text-[12.5px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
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
        </motion.button>
      </div>
    </form>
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
        <Dialog.Popup className="bui-dialog-popup popover-surface z-50 flex h-[min(86vh,700px)] w-[min(94vw,800px)] flex-col overflow-hidden rounded-2xl outline-none md:flex-row">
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

              <nav
                className="flex flex-row gap-1 overflow-x-auto md:flex-col"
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
                  ] as const
                ).map(({ id, label, Icon }) => {
                  const active = tab === id;
                  return (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setTab(id)}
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
                    </button>
                  );
                })}
              </nav>
            </aside>

            {/* V1 Right Detail Area */}
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">
              <div
                className="flex shrink-0 items-center justify-between gap-3 border-b px-5 py-3.5"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <div className="min-w-0">
                  <div className="truncate text-[14.5px] font-semibold tracking-tight">
                    {tab === "general" ? t("generalTab") : t("providersTab")}
                  </div>
                </div>
                <Dialog.Close
                  className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center"
                  aria-label={t("close")}
                >
                  <X className="h-4 w-4" />
                </Dialog.Close>
              </div>

              <div className="thin-scroll min-h-0 flex-1 overflow-y-auto px-5 py-4">
                <AnimatePresence mode="wait" initial={false}>
                  {tab === "general" ? (
                    <motion.div
                      key="tab-general"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
                      className="space-y-4"
                    >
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
                        <select
                          aria-label={t("languageLabel")}
                          value={(i18n.resolvedLanguage ?? "zh").startsWith("en") ? "en" : "zh"}
                          onChange={(e) => void i18n.changeLanguage(e.target.value)}
                          className="h-8 rounded-lg border px-2.5 text-[12.5px] outline-none"
                          style={{
                            borderColor: "var(--border-strong)",
                            background: "var(--bg-canvas)",
                            color: "var(--text-primary)",
                          }}
                        >
                          <option value="zh">简体中文</option>
                          <option value="en">English</option>
                        </select>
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
                        <div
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
                              <button
                                key={id}
                                type="button"
                                onClick={() => onSetTheme(id)}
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
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    </motion.div>
                  ) : (
                    <motion.div
                      key="tab-providers"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
                      className="space-y-3"
                    >
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="text-[12px] font-medium"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {t("configuredProviders")} ({providers.length})
                    </span>
                    <motion.button
                      type="button"
                      whileTap={{ scale: 0.97 }}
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
                    </motion.button>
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

                  <div className="space-y-2">
                    <AnimatePresence initial={false}>
                      {providers.map((provider) => {
                        const isOpen = editingId === provider.id && formOpen;
                        return (
                          <motion.div
                            key={provider.id}
                            layout
                            initial={{ opacity: 0, y: 6 }}
                            animate={{ opacity: 1, y: 0 }}
                            exit={{ opacity: 0, height: 0 }}
                            transition={{ duration: 0.16 }}
                            className="overflow-hidden rounded-xl border"
                            style={{
                              borderColor: isOpen
                                ? "var(--border-strong)"
                                : "var(--border-hairline)",
                              background: "var(--bg-surface)",
                            }}
                          >
                            <div className="flex items-center justify-between gap-2 px-3.5 py-2.5">
                              <button
                                type="button"
                                onClick={() => toggleEditProvider(provider)}
                                className="flex min-w-0 flex-1 items-center gap-2 text-left"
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
                                      className="shrink-0 rounded px-1.5 py-0.5 font-mono text-[10px]"
                                      style={{
                                        background: "var(--bg-subtle)",
                                        color: "var(--text-muted)",
                                      }}
                                    >
                                      {provider.protocol}
                                    </span>
                                  </div>
                                  <div
                                    className="mt-0.5 truncate font-mono text-[11px]"
                                    style={{ color: "var(--text-muted)" }}
                                  >
                                    {provider.base_url} ·{" "}
                                    {provider.models.length} models
                                  </div>
                                </div>
                              </button>
                              <button
                                type="button"
                                onClick={() =>
                                  void handleDeleteProvider(provider.id)
                                }
                                aria-label={t("delete")}
                                className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center hover:text-red-500"
                                style={{ color: "var(--text-muted)" }}
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </button>
                            </div>

                            <AnimatePresence initial={false}>
                              {isOpen && (
                                <motion.div
                                  initial={{ opacity: 0, height: 0 }}
                                  animate={{ opacity: 1, height: "auto" }}
                                  exit={{ opacity: 0, height: 0 }}
                                  transition={{
                                    duration: 0.18,
                                    ease: [0.22, 1, 0.36, 1],
                                  }}
                                  className="overflow-hidden border-t p-3"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                  }}
                                >
                                  {renderProviderForm()}
                                </motion.div>
                              )}
                            </AnimatePresence>
                          </motion.div>
                        );
                      })}
                    </AnimatePresence>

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
                  </div>
                </motion.div>
                  )}
                </AnimatePresence>
              </div>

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
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
