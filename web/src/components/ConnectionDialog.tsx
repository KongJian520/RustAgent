import { useEffect, useState } from "react";
import { Dialog } from "@base-ui/react/dialog";
import { Tabs } from "@base-ui/react/tabs";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  ChevronDown,
  Eye,
  EyeOff,
  Image as ImageIcon,
  KeyRound,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { toast } from "./GlobalToaster";
import type {
  CredentialInfo,
  DispatcherTunables,
  ModelModality,
  ProviderEntryPatch,
  ProviderEntryView,
} from "../types/protocol";

interface ConnectionDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

type SettingsTab = "providers" | "runtime" | "plugins" | "kernel";

interface ProviderDraft {
  uid: string;
  name: string;
  preset: string;
  baseUrl: string;
  models: string[];
  modelModalities: Record<string, ModelModality[]>;
  defaultModel: string;
  apiKeyEnv: string;
  timeoutSecs: number;
  maxConcurrency: string;
  credential: CredentialInfo;
}

interface PresetTemplate {
  id: string;
  label: string;
  defaultName: string;
  preset: string;
  baseUrl: string;
  models: string[];
}

const PRESET_TEMPLATES: PresetTemplate[] = [
  {
    id: "deepseek",
    label: "DeepSeek",
    defaultName: "deepseek",
    preset: "deepseek",
    baseUrl: "https://api.deepseek.com/v1",
    models: ["deepseek-reasoner", "deepseek-chat"],
  },
  {
    id: "openai",
    label: "OpenAI",
    defaultName: "openai",
    preset: "",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-4.1", "gpt-4o", "o3-mini"],
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    defaultName: "openrouter",
    preset: "",
    baseUrl: "https://openrouter.ai/api/v1",
    models: ["anthropic/claude-sonnet-4", "openai/gpt-4.1"],
  },
  {
    id: "ollama",
    label: "Ollama 本地",
    defaultName: "ollama",
    preset: "",
    baseUrl: "http://127.0.0.1:11434/v1",
    models: ["qwen2.5-coder:14b"],
  },
  {
    id: "custom",
    label: "自定义网关",
    defaultName: "custom-llm",
    preset: "",
    baseUrl: "http://127.0.0.1:8000/v1",
    models: [],
  },
];

const EMPTY_DISPATCHER: DispatcherTunables = {
  bootstrapEnabled: true,
  maxIterations: 24,
  maxParallelExplores: 3,
  bootstrapTimeoutSecs: 180,
  reasonTimeoutSecs: 120,
  exploreTimeoutSecs: 420,
};

const TAB_ITEMS: { id: SettingsTab; label: string }[] = [
  { id: "providers", label: "模型与 Provider" },
  { id: "runtime", label: "运行参数" },
  { id: "plugins", label: "插件与工具" },
  { id: "kernel", label: "内核槽位" },
];

const SPRING_FAST = { type: "spring" as const, stiffness: 460, damping: 34 };
const SPRING_MODAL = { type: "spring" as const, stiffness: 420, damping: 32 };

function generateHarnessCredId(): string {
  return `harness.cred.${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

function resolveInternalKeyRef(prov: ProviderDraft): string {
  const explicit = prov.apiKeyEnv.trim();
  if (explicit) return explicit;
  return generateHarnessCredId();
}

function inferDefaultModalities(modelName: string): ModelModality[] {
  if (
    /gpt-4o|gpt-4\.1|gpt-5|claude|gemini|vision|\bvl\b|-vl|qwen.*vl|pixtral|llava|glm-4v|minicpm-v|internvl|\bo3\b|\bo4\b/i.test(
      modelName,
    )
  ) {
    return ["text", "image"];
  }
  return ["text"];
}

function normalizeModalities(raw?: ModelModality[]): ModelModality[] {
  if (!raw || raw.length === 0) return ["text"];
  return raw.includes("image") ? ["text", "image"] : ["text"];
}

function toProviderDrafts(entries: ProviderEntryView[]): ProviderDraft[] {
  const seenRefs = new Set<string>();
  return entries.map((entry) => {
    const models =
      entry.models.length > 0 ? entry.models : entry.defaultModel ? [entry.defaultModel] : [];
    const modelModalities: Record<string, ModelModality[]> = {};
    const existingMap = entry.modelModalities ?? {};
    for (const m of models) {
      modelModalities[m] = existingMap[m] ? normalizeModalities(existingMap[m]) : ["text"];
    }
    for (const [m, mods] of Object.entries(existingMap)) {
      if (!modelModalities[m]) {
        modelModalities[m] = normalizeModalities(mods);
      }
    }
    const rawRef = entry.apiKeyEnv.trim();
    const hasCollision = !rawRef || seenRefs.has(rawRef);
    const keyRef = hasCollision ? generateHarnessCredId() : rawRef;
    seenRefs.add(keyRef);
    const credential: CredentialInfo = hasCollision
      ? {
          keyRef,
          configured: false,
          source: "none",
          maskedPreview: null,
          writable: true,
        }
      : entry.credential;
    return {
      uid: entry.name,
      name: entry.name,
      preset: entry.preset,
      baseUrl: entry.baseUrl,
      models,
      modelModalities,
      defaultModel: entry.defaultModel,
      apiKeyEnv: keyRef,
      timeoutSecs: entry.timeoutSecs || 120,
      maxConcurrency: entry.maxConcurrency ? String(entry.maxConcurrency) : "",
      credential,
    };
  });
}

function uniqueProviderName(base: string, existing: ProviderDraft[]): string {
  const taken = new Set(existing.map((p) => p.name));
  if (!taken.has(base)) return base;
  let i = 2;
  while (taken.has(`${base}-${i}`)) i += 1;
  return `${base}-${i}`;
}

export function ConnectionDialog({ open, onOpenChange }: ConnectionDialogProps) {
  const {
    apiBase,
    connected,
    runtimeConfig,
    lastReconcile,
    setApiBase,
    syncFromServer,
    fetchRuntimeConfig,
    patchRuntimeConfig,
    unsetCredential,
    discoverProviderModels,
  } = useWorkbenchStore();

  const [activeTab, setActiveTab] = useState<SettingsTab>("providers");
  const [baseDraft, setBaseDraft] = useState(apiBase);

  const [defaultProvider, setDefaultProvider] = useState("");
  const [providers, setProviders] = useState<ProviderDraft[]>([]);
  const [expandedUid, setExpandedUid] = useState<string | null>(null);
  const [showAddPicker, setShowAddPicker] = useState(false);

  // Per-provider transient UI state (keyed by uid so renaming provider doesn't lose draft)
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [keyVisible, setKeyVisible] = useState<Record<string, boolean>>({});
  const [keySaving, setKeySaving] = useState<Record<string, boolean>>({});
  const [discoveredModels, setDiscoveredModels] = useState<Record<string, string[]>>({});
  const [discovering, setDiscovering] = useState<Record<string, boolean>>({});
  const [modelSearch, setModelSearch] = useState<Record<string, string>>({});

  const [maxSteps, setMaxSteps] = useState(32);
  const [skillsDirs, setSkillsDirs] = useState("");
  const [dispatcher, setDispatcher] = useState<DispatcherTunables>(EMPTY_DISPATCHER);
  const [pluginToggles, setPluginToggles] = useState<Record<string, boolean>>({});
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (open) {
      setExpandedUid(null);
      setShowAddPicker(false);
      if (connected) {
        void fetchRuntimeConfig();
      }
    }
  }, [open, connected, fetchRuntimeConfig]);

  useEffect(() => {
    setBaseDraft(apiBase);
    if (!runtimeConfig) return;
    const nextProviders = toProviderDrafts(runtimeConfig.providers);
    setProviders(nextProviders);
    setDefaultProvider(runtimeConfig.defaultProvider || nextProviders[0]?.name || "");
    setExpandedUid((prev) => (prev && nextProviders.some((p) => p.uid === prev) ? prev : null));
    setMaxSteps(runtimeConfig.maxStepsPerTurn);
    setSkillsDirs(runtimeConfig.skillsDirs.join(", "));
    setDispatcher(runtimeConfig.dispatcher);
    const toggles: Record<string, boolean> = {};
    for (const p of runtimeConfig.plugins) {
      toggles[p.id] = p.enabled;
    }
    setPluginToggles(toggles);
  }, [apiBase, runtimeConfig, open]);

  const handleReconnect = async () => {
    setSaving(true);
    setApiBase(baseDraft.trim());
    await syncFromServer();
    setSaving(false);
    if (useWorkbenchStore.getState().connected) {
      toast.success("已重新同步后端会话与运行期配置");
    } else {
      toast.error(useWorkbenchStore.getState().connectionError ?? "连接后端失败");
    }
  };

  const updateProvider = (
    uid: string,
    patch: Partial<Omit<ProviderDraft, "uid" | "credential">>,
  ) => {
    setProviders((prev) =>
      prev.map((p) => {
        if (p.uid !== uid) return p;
        const next = { ...p, ...patch };
        if (patch.name !== undefined && p.name === defaultProvider) {
          setDefaultProvider(patch.name);
        }
        return next;
      }),
    );
  };

  const toggleModelEnabled = (uid: string, modelId: string) => {
    const clean = modelId.trim();
    if (!clean) return;
    setProviders((prev) =>
      prev.map((p) => {
        if (p.uid !== uid) return p;
        const exists = p.models.includes(clean);
        const models = exists ? p.models.filter((m) => m !== clean) : [...p.models, clean];
        const modelModalities = { ...p.modelModalities };
        if (!exists && !modelModalities[clean]) {
          modelModalities[clean] = inferDefaultModalities(clean);
        }
        return { ...p, models, modelModalities };
      }),
    );
  };

  const toggleModelImageModality = (uid: string, modelId: string) => {
    setProviders((prev) =>
      prev.map((p) => {
        if (p.uid !== uid) return p;
        const current = normalizeModalities(p.modelModalities[modelId]);
        const next: ModelModality[] = current.includes("image") ? ["text"] : ["text", "image"];
        return {
          ...p,
          modelModalities: {
            ...p.modelModalities,
            [modelId]: next,
          },
        };
      }),
    );
  };

  const handleAddPreset = (tpl: PresetTemplate) => {
    const nextName = uniqueProviderName(tpl.defaultName, providers);
    const uid = `${nextName}-${Date.now()}`;
    const keyRef = generateHarnessCredId();
    const modelModalities: Record<string, ModelModality[]> = {};
    for (const m of tpl.models) {
      modelModalities[m] = inferDefaultModalities(m);
    }
    const draft: ProviderDraft = {
      uid,
      name: nextName,
      preset: tpl.preset,
      baseUrl: tpl.baseUrl,
      models: [...tpl.models],
      modelModalities,
      defaultModel: tpl.models[0] ?? "",
      apiKeyEnv: keyRef,
      timeoutSecs: 120,
      maxConcurrency: "",
      credential: {
        keyRef,
        configured: false,
        source: "none",
        maskedPreview: null,
        writable: true,
      },
    };
    setProviders((prev) => [...prev, draft]);
    if (!defaultProvider) setDefaultProvider(nextName);
    setExpandedUid(uid);
    setShowAddPicker(false);
    toast.info(
      `已新建 Provider「${nextName}」`,
      "填入 API Key 并勾选模型后，点击「应用并持久化」即可生效",
    );
  };

  const handleRemoveProvider = (uid: string, name: string) => {
    const remaining = providers.filter((p) => p.uid !== uid);
    setProviders(remaining);
    if (defaultProvider === name) {
      setDefaultProvider(remaining[0]?.name ?? "");
    }
    if (expandedUid === uid) {
      setExpandedUid(null);
    }
  };

  const handleClearKey = async (prov: ProviderDraft) => {
    const keyRef = resolveInternalKeyRef(prov);
    setKeySaving((prev) => ({ ...prev, [prov.uid]: true }));
    const res = await unsetCredential(keyRef);
    setKeySaving((prev) => ({ ...prev, [prov.uid]: false }));
    if (res.ok && res.info) {
      setProviders((prev) =>
        prev.map((p) => (p.uid === prov.uid ? { ...p, credential: res.info! } : p)),
      );
      toast.success(`已清除「${prov.name}」的本地保存密钥`);
    } else {
      toast.error(res.error ?? "清除密钥失败");
    }
  };

  const handleDiscoverModels = async (prov: ProviderDraft) => {
    if (!prov.baseUrl.trim()) {
      toast.error("请先填写 Base URL 再拉取可用模型");
      return;
    }
    setDiscovering((prev) => ({ ...prev, [prov.uid]: true }));
    const res = await discoverProviderModels({
      baseUrl: prov.baseUrl.trim(),
      apiKeyEnv: prov.credential.configured ? resolveInternalKeyRef(prov) : undefined,
      apiKeyOverride: (keyDrafts[prov.uid] ?? "").trim() || undefined,
    });
    setDiscovering((prev) => ({ ...prev, [prov.uid]: false }));
    if (res.ok) {
      setDiscoveredModels((prev) => ({ ...prev, [prov.uid]: res.models }));
      if (res.models.length > 0) {
        toast.success(`拉取到 ${res.models.length} 个模型`, "可用搜索框筛选并点击勾选");
      } else {
        toast.info("上游返回空模型列表", "可在下方输入框直接输入模型 ID 并回车添加");
      }
    } else {
      toast.error(res.error ?? "拉取可用模型失败");
    }
  };

  const handleHotReconcile = async () => {
    if (!connected || !runtimeConfig) {
      toast.error("请先连接到运行中的 ai-harness serve 后端");
      return;
    }
    setSaving(true);

    const dirs = skillsDirs
      .split(",")
      .map((x) => x.trim())
      .filter(Boolean);

    const providerPatches: ProviderEntryPatch[] = providers.map((p) => {
      const parsedConc = Number(p.maxConcurrency);
      const effectiveDefault =
        p.models.includes(p.defaultModel) ? p.defaultModel : (p.models[0] ?? p.defaultModel);
      const typedKey = (keyDrafts[p.uid] ?? "").trim();
      const modelModalities: Record<string, ModelModality[]> = {};
      for (const m of p.models) {
        modelModalities[m] = normalizeModalities(p.modelModalities[m]);
      }
      return {
        name: p.name.trim(),
        preset: p.preset.trim() || undefined,
        baseUrl: p.baseUrl.trim() || undefined,
        defaultModel: effectiveDefault || undefined,
        models: p.models,
        modelModalities,
        apiKeyEnv: resolveInternalKeyRef(p),
        apiKey: typedKey || undefined,
        timeoutSecs: Math.max(5, Number(p.timeoutSecs) || 120),
        maxConcurrency:
          p.maxConcurrency.trim() && Number.isFinite(parsedConc) && parsedConc > 0
            ? Math.floor(parsedConc)
            : undefined,
      };
    });

    const nextDefault =
      providers.some((p) => p.name.trim() === defaultProvider.trim())
        ? defaultProvider.trim()
        : (providerPatches[0]?.name ?? "");

    const res = await patchRuntimeConfig({
      dispatcher,
      defaultProvider: nextDefault,
      providers: providerPatches,
      maxStepsPerTurn: Math.max(1, Number(maxSteps) || 32),
      skillsDirs: dirs,
      pluginToggles,
    });
    setSaving(false);
    if (res.ok) {
      setKeyDrafts({});
      setKeyVisible({});
      toast.success("配置与密钥已完成热重载", "已由 Harness 安全托管，可在主界面随时切换模型");
    } else {
      toast.error(res.error ?? "热更新失败");
    }
  };

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px] transition-opacity duration-200" />
        <Dialog.Popup className="fixed left-1/2 top-1/2 z-50 w-[94vw] max-w-[600px] -translate-x-1/2 -translate-y-1/2 outline-none">
          <motion.div
            initial={{ opacity: 0, scale: 0.96, y: 10 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            transition={SPRING_MODAL}
            className="popover-surface rounded-2xl p-4 sm:p-5 gap-3.5 max-h-[90vh] flex flex-col overflow-hidden"
          >
            <div className="flex items-center justify-between shrink-0">
              <div>
                <Dialog.Title className="text-[15.5px] font-semibold tracking-tight">
                  运行期配置与插件热重载
                </Dialog.Title>
                <Dialog.Description
                  className="text-[12px] mt-0.5"
                  style={{ color: "var(--text-muted)" }}
                >
                  {connected
                    ? "在这里配置 Provider 与可用模型，对话页可随时一键切换当前模型"
                    : "未连接后端 · 请在「运行参数」确认 ai-harness serve 地址并同步"}
                </Dialog.Description>
              </div>
              <Dialog.Close className="bui-icon-btn w-7 h-7 flex items-center justify-center">
                <X className="w-4 h-4" />
              </Dialog.Close>
            </div>

            <Tabs.Root
              value={activeTab}
              onValueChange={(v) => setActiveTab(v as SettingsTab)}
              className="flex-1 min-h-0 flex flex-col"
            >
              <Tabs.List
                className="relative grid grid-cols-4 p-1 rounded-xl text-[12px] font-medium shrink-0"
                style={{ background: "var(--bg-hover)" }}
              >
                {TAB_ITEMS.map((item) => {
                  const selected = activeTab === item.id;
                  return (
                    <Tabs.Tab
                      key={item.id}
                      value={item.id}
                      className="relative z-10 py-1.5 px-1 rounded-lg transition-colors outline-none text-[11.5px] sm:text-[12px] truncate"
                      style={{
                        color: selected ? "var(--text-primary)" : "var(--text-muted)",
                      }}
                    >
                      {selected && (
                        <motion.span
                          layoutId="settings-tab-pill"
                          transition={SPRING_FAST}
                          className="absolute inset-0 rounded-lg -z-10 shadow-sm"
                          style={{ background: "var(--bg-surface)" }}
                        />
                      )}
                      {item.label}
                    </Tabs.Tab>
                  );
                })}
              </Tabs.List>

              <div className="flex-1 min-h-0 overflow-y-auto thin-scroll pt-3 pr-1 pb-1">
                <AnimatePresence mode="wait" initial={false}>
                  {activeTab === "providers" && (
                    <motion.div
                      key="tab-providers"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.16, ease: "easeOut" }}
                      className="space-y-3"
                    >
                      {runtimeConfig ? (
                        <>
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[12px] font-medium">
                              已配置 Provider ({providers.length})
                            </span>
                            <motion.button
                              type="button"
                              whileTap={{ scale: 0.97 }}
                              onClick={() => setShowAddPicker((v) => !v)}
                              className="h-7 px-2.5 rounded-lg border text-[12px] font-medium flex items-center gap-1"
                              style={{
                                borderColor: "var(--border-strong)",
                                background: showAddPicker ? "var(--bg-subtle)" : "transparent",
                              }}
                            >
                              <Plus className="w-3.5 h-3.5" />
                              添加 Provider
                            </motion.button>
                          </div>

                          <AnimatePresence initial={false}>
                            {showAddPicker && (
                              <motion.div
                                key="preset-picker"
                                initial={{ opacity: 0, height: 0 }}
                                animate={{ opacity: 1, height: "auto" }}
                                exit={{ opacity: 0, height: 0 }}
                                transition={{ duration: 0.2, ease: "easeOut" }}
                                className="overflow-hidden"
                              >
                                <div
                                  className="p-3 rounded-xl border space-y-2"
                                  style={{
                                    borderColor: "var(--border-strong)",
                                    background: "var(--bg-subtle)",
                                  }}
                                >
                                  <div
                                    className="text-[11.5px] font-medium"
                                    style={{ color: "var(--text-muted)" }}
                                  >
                                    选择预设或添加自定义 OpenAI 兼容网关
                                  </div>
                                  <div className="flex flex-wrap gap-1.5">
                                    {PRESET_TEMPLATES.map((tpl) => (
                                      <motion.button
                                        key={tpl.id}
                                        type="button"
                                        whileHover={{ y: -1 }}
                                        whileTap={{ scale: 0.97 }}
                                        onClick={() => handleAddPreset(tpl)}
                                        className="px-2.5 py-1.5 rounded-lg border text-[12px] font-medium transition-colors"
                                        style={{
                                          borderColor: "var(--border-hairline)",
                                          background: "var(--bg-surface)",
                                        }}
                                      >
                                        + {tpl.label}
                                      </motion.button>
                                    ))}
                                  </div>
                                </div>
                              </motion.div>
                            )}
                          </AnimatePresence>

                          <div className="space-y-2">
                            <AnimatePresence initial={false}>
                              {providers.map((prov) => {
                                const isOpen = expandedUid === prov.uid;
                                const cred = prov.credential;
                                const draftKey = keyDrafts[prov.uid] ?? "";
                                const showSecret = !!keyVisible[prov.uid];
                                const isClearingKey = !!keySaving[prov.uid];
                                const isDiscovering = !!discovering[prov.uid];
                                const fetched = discoveredModels[prov.uid] ?? [];
                                const searchText = modelSearch[prov.uid] ?? "";
                                const searchLower = searchText.trim().toLowerCase();
                                const filteredFetched = searchLower
                                  ? fetched.filter((m) => m.toLowerCase().includes(searchLower))
                                  : fetched;
                                const hasKeyReady = cred.configured || draftKey.trim().length > 0;

                                return (
                                  <motion.div
                                    key={prov.uid}
                                    layout
                                    initial={{ opacity: 0, y: 8 }}
                                    animate={{ opacity: 1, y: 0 }}
                                    exit={{ opacity: 0, scale: 0.97 }}
                                    transition={{ duration: 0.18 }}
                                    className="rounded-xl border overflow-hidden"
                                    style={{
                                      borderColor: isOpen
                                        ? "var(--border-strong)"
                                        : "var(--border-hairline)",
                                      background: isOpen ? "var(--bg-canvas)" : "var(--bg-subtle)",
                                    }}
                                  >
                                    <button
                                      type="button"
                                      onClick={() => setExpandedUid(isOpen ? null : prov.uid)}
                                      className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-left"
                                    >
                                      <div className="min-w-0 flex-1">
                                        <div className="flex items-center gap-2 flex-wrap">
                                          <span className="font-mono text-[13px] font-semibold">
                                            {prov.name || "未命名"}
                                          </span>
                                          <span
                                            className="px-1.5 py-0.5 rounded-md text-[10.5px] font-mono"
                                            style={{
                                              background: "var(--bg-surface)",
                                              color: "var(--text-secondary)",
                                            }}
                                          >
                                            {prov.models.length} 个已启用模型
                                          </span>
                                        </div>
                                        <div
                                          className="text-[11px] font-mono mt-0.5 flex items-center gap-2 flex-wrap"
                                          style={{ color: "var(--text-muted)" }}
                                        >
                                          <span className="inline-flex items-center gap-1">
                                            <span
                                              className="w-1.5 h-1.5 rounded-full"
                                              style={{
                                                background: hasKeyReady
                                                  ? "var(--status-run)"
                                                  : "#d97706",
                                              }}
                                            />
                                            {draftKey.trim()
                                              ? "已输入新密钥（点下方保存生效）"
                                              : cred.source === "store"
                                                ? `密钥已加密保存 · ${cred.maskedPreview ?? "••••"}`
                                                : cred.source === "env"
                                                  ? "密钥已由 Harness 托管"
                                                  : "未配置 API Key"}
                                          </span>
                                        </div>
                                      </div>
                                      <motion.span
                                        animate={{ rotate: isOpen ? 180 : 0 }}
                                        transition={{ duration: 0.18 }}
                                        className="shrink-0"
                                        style={{ color: "var(--text-muted)" }}
                                      >
                                        <ChevronDown className="w-4 h-4" />
                                      </motion.span>
                                    </button>

                                    <AnimatePresence initial={false}>
                                      {isOpen && (
                                        <motion.div
                                          key={`${prov.uid}-body`}
                                          initial={{ height: 0, opacity: 0 }}
                                          animate={{ height: "auto", opacity: 1 }}
                                          exit={{ height: 0, opacity: 0 }}
                                          transition={{ duration: 0.2, ease: "easeInOut" }}
                                          className="overflow-hidden"
                                        >
                                          <div
                                            className="px-3.5 pb-3.5 pt-2.5 border-t space-y-3"
                                            style={{ borderColor: "var(--border-hairline)" }}
                                          >
                                            <div className="flex items-end gap-2">
                                              <div className="flex-1 space-y-1">
                                                <label
                                                  className="text-[11px] font-medium"
                                                  style={{ color: "var(--text-muted)" }}
                                                >
                                                  Provider 名称
                                                </label>
                                                <input
                                                  type="text"
                                                  value={prov.name}
                                                  onChange={(e) =>
                                                    updateProvider(prov.uid, {
                                                      name: e.target.value,
                                                    })
                                                  }
                                                  placeholder="my-gateway"
                                                  className="w-full h-8.5 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                                  style={{ borderColor: "var(--border-strong)" }}
                                                />
                                              </div>
                                              <button
                                                type="button"
                                                onClick={() =>
                                                  handleRemoveProvider(prov.uid, prov.name)
                                                }
                                                className="h-8.5 px-2.5 rounded-lg border text-[11.5px] flex items-center gap-1 hover:opacity-80 shrink-0"
                                                style={{
                                                  borderColor: "var(--border-hairline)",
                                                  color: "#dc2626",
                                                }}
                                              >
                                                <Trash2 className="w-3.5 h-3.5" />
                                                移除
                                              </button>
                                            </div>

                                            <div className="space-y-1">
                                              <label
                                                className="text-[11px] font-medium"
                                                style={{ color: "var(--text-muted)" }}
                                              >
                                                Base URL (OpenAI 兼容端点)
                                              </label>
                                              <input
                                                type="url"
                                                value={prov.baseUrl}
                                                onChange={(e) =>
                                                  updateProvider(prov.uid, {
                                                    baseUrl: e.target.value,
                                                  })
                                                }
                                                placeholder="https://api.deepseek.com/v1"
                                                className="w-full h-8.5 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                                style={{ borderColor: "var(--border-strong)" }}
                                              />
                                            </div>

                                            {/* Single clean API Key input — no api_key_env plumbing */}
                                            <div className="space-y-1">
                                              <div className="flex items-center justify-between gap-2">
                                                <label
                                                  className="text-[11px] font-medium flex items-center gap-1.5"
                                                  style={{ color: "var(--text-muted)" }}
                                                >
                                                  <KeyRound className="w-3.5 h-3.5" />
                                                  API Key
                                                  {cred.source === "store" && (
                                                    <span
                                                      className="font-mono text-[10.5px]"
                                                      style={{ color: "var(--status-run)" }}
                                                    >
                                                      ({cred.maskedPreview ?? "已保存"})
                                                    </span>
                                                  )}
                                                </label>
                                                {cred.source === "store" && (
                                                  <button
                                                    type="button"
                                                    disabled={isClearingKey}
                                                    onClick={() => void handleClearKey(prov)}
                                                    className="text-[11px] hover:opacity-80 disabled:opacity-40"
                                                    style={{ color: "#dc2626" }}
                                                  >
                                                    清除已存密钥
                                                  </button>
                                                )}
                                              </div>
                                              <div
                                                className="flex items-center h-8.5 px-2.5 rounded-lg border"
                                                style={{
                                                  borderColor: "var(--border-strong)",
                                                  background: "var(--bg-surface)",
                                                }}
                                              >
                                                <input
                                                  type={showSecret ? "text" : "password"}
                                                  value={draftKey}
                                                  onChange={(e) =>
                                                    setKeyDrafts((prev) => ({
                                                      ...prev,
                                                      [prov.uid]: e.target.value,
                                                    }))
                                                  }
                                                  placeholder={
                                                    cred.configured
                                                      ? "留空保持现有密钥不变，输入新密钥可替换"
                                                      : "输入 API Key（将只写存入本地 0600 凭据库）"
                                                  }
                                                  className="w-full bg-transparent outline-none text-[12px] font-mono"
                                                />
                                                <button
                                                  type="button"
                                                  onClick={() =>
                                                    setKeyVisible((prev) => ({
                                                      ...prev,
                                                      [prov.uid]: !prev[prov.uid],
                                                    }))
                                                  }
                                                  className="p-0.5 opacity-70 hover:opacity-100 shrink-0"
                                                  aria-label={showSecret ? "隐藏明文" : "显示明文"}
                                                >
                                                  {showSecret ? (
                                                    <EyeOff className="w-3.5 h-3.5" />
                                                  ) : (
                                                    <Eye className="w-3.5 h-3.5" />
                                                  )}
                                                </button>
                                              </div>
                                            </div>

                                            {/* Enabled Models + Discover & Search Filter */}
                                            <div className="space-y-2">
                                              <div className="flex items-center justify-between gap-2">
                                                <label
                                                  className="text-[11px] font-medium"
                                                  style={{ color: "var(--text-muted)" }}
                                                >
                                                  可用模型清单 ({prov.models.length})
                                                </label>
                                                <button
                                                  type="button"
                                                  disabled={isDiscovering}
                                                  onClick={() => void handleDiscoverModels(prov)}
                                                  className="text-[11.5px] font-medium inline-flex items-center gap-1 px-2 py-0.5 rounded-md border hover:opacity-80 disabled:opacity-40"
                                                  style={{
                                                    borderColor: "var(--border-strong)",
                                                    color: "var(--text-secondary)",
                                                  }}
                                                >
                                                  {isDiscovering ? (
                                                    <Loader2 className="w-3 h-3 animate-spin" />
                                                  ) : (
                                                    <Sparkles className="w-3 h-3" />
                                                  )}
                                                  {isDiscovering ? "拉取中…" : "拉取可用模型"}
                                                </button>
                                              </div>

                                              {/* Selected models with per-model input modalities (text / image) */}
                                              {prov.models.length > 0 && (
                                                <div className="space-y-1.5">
                                                  {prov.models.map((m) => {
                                                    const mods = normalizeModalities(
                                                      prov.modelModalities[m],
                                                    );
                                                    const hasImage = mods.includes("image");
                                                    return (
                                                      <div
                                                        key={m}
                                                        className="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg border"
                                                        style={{
                                                          borderColor: "var(--border-hairline)",
                                                          background: "var(--bg-surface)",
                                                        }}
                                                      >
                                                        <span className="text-[11.5px] font-mono truncate">
                                                          {m}
                                                        </span>
                                                        <div className="flex items-center gap-1.5 shrink-0">
                                                          <span
                                                            className="px-1.5 py-0.5 rounded text-[10.5px] font-medium select-none"
                                                            style={{
                                                              background: "var(--bg-subtle)",
                                                              color: "var(--text-secondary)",
                                                            }}
                                                            title="所有模型默认支持文本输入"
                                                          >
                                                            文本
                                                          </span>
                                                          <button
                                                            type="button"
                                                            onClick={() =>
                                                              toggleModelImageModality(prov.uid, m)
                                                            }
                                                            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10.5px] font-medium border transition-colors"
                                                            style={{
                                                              borderColor: hasImage
                                                                ? "var(--accent-solid)"
                                                                : "var(--border-hairline)",
                                                              background: hasImage
                                                                ? "var(--accent-solid)"
                                                                : "transparent",
                                                              color: hasImage
                                                                ? "var(--accent-solid-text)"
                                                                : "var(--text-muted)",
                                                            }}
                                                            title={
                                                              hasImage
                                                                ? "已开启图像输入：上传图片将以多模态发送给该模型"
                                                                : "点击开启图像输入（仅限视觉多模态模型）"
                                                            }
                                                          >
                                                            <ImageIcon className="w-3 h-3" />
                                                            <span>图像</span>
                                                          </button>
                                                          <button
                                                            type="button"
                                                            onClick={() =>
                                                              toggleModelEnabled(prov.uid, m)
                                                            }
                                                            className="p-0.5 opacity-60 hover:opacity-100"
                                                            aria-label={`移除模型 ${m}`}
                                                          >
                                                            <X className="w-3.5 h-3.5" />
                                                          </button>
                                                        </div>
                                                      </div>
                                                    );
                                                  })}
                                                </div>
                                              )}

                                              {/* Search discovered models or manually add on Enter */}
                                              <div
                                                className="flex items-center gap-2 h-8.5 px-2.5 rounded-lg border"
                                                style={{
                                                  borderColor: "var(--border-strong)",
                                                  background: "var(--bg-surface)",
                                                }}
                                              >
                                                <Search
                                                  className="w-3.5 h-3.5 shrink-0"
                                                  style={{ color: "var(--text-muted)" }}
                                                />
                                                <input
                                                  type="text"
                                                  value={searchText}
                                                  onChange={(e) =>
                                                    setModelSearch((prev) => ({
                                                      ...prev,
                                                      [prov.uid]: e.target.value,
                                                    }))
                                                  }
                                                  onKeyDown={(e) => {
                                                    if (e.key === "Enter" && searchText.trim()) {
                                                      e.preventDefault();
                                                      if (!prov.models.includes(searchText.trim())) {
                                                        toggleModelEnabled(
                                                          prov.uid,
                                                          searchText.trim(),
                                                        );
                                                      }
                                                      setModelSearch((prev) => ({
                                                        ...prev,
                                                        [prov.uid]: "",
                                                      }));
                                                    }
                                                  }}
                                                  placeholder={
                                                    fetched.length > 0
                                                      ? `搜索 ${fetched.length} 个已拉取模型（如 4.1 / deepseek），或回车手动添加`
                                                      : "输入模型 ID 回车添加，或点右上角「拉取可用模型」"
                                                  }
                                                  className="w-full bg-transparent outline-none text-[12px] font-mono"
                                                />
                                                {searchText && (
                                                  <button
                                                    type="button"
                                                    onClick={() =>
                                                      setModelSearch((prev) => ({
                                                        ...prev,
                                                        [prov.uid]: "",
                                                      }))
                                                    }
                                                    className="opacity-60 hover:opacity-100"
                                                  >
                                                    <X className="w-3.5 h-3.5" />
                                                  </button>
                                                )}
                                              </div>

                                              <AnimatePresence>
                                                {fetched.length > 0 && (
                                                  <motion.div
                                                    initial={{ opacity: 0, height: 0 }}
                                                    animate={{ opacity: 1, height: "auto" }}
                                                    exit={{ opacity: 0, height: 0 }}
                                                    className="overflow-hidden"
                                                  >
                                                    <div
                                                      className="p-2 rounded-xl border max-h-36 overflow-y-auto thin-scroll space-y-1.5"
                                                      style={{
                                                        borderColor: "var(--border-hairline)",
                                                        background: "var(--bg-subtle)",
                                                      }}
                                                    >
                                                      <div className="flex flex-wrap gap-1.5">
                                                        {filteredFetched.map((m) => {
                                                          const enabled = prov.models.includes(m);
                                                          return (
                                                            <button
                                                              key={m}
                                                              type="button"
                                                              onClick={() =>
                                                                toggleModelEnabled(prov.uid, m)
                                                              }
                                                              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-mono border transition-colors"
                                                              style={{
                                                                borderColor: enabled
                                                                  ? "var(--accent-solid)"
                                                                  : "var(--border-hairline)",
                                                                background: enabled
                                                                  ? "var(--accent-solid)"
                                                                  : "var(--bg-surface)",
                                                                color: enabled
                                                                  ? "var(--accent-solid-text)"
                                                                  : "var(--text-secondary)",
                                                              }}
                                                            >
                                                              {enabled ? (
                                                                <Check className="w-3 h-3 shrink-0" />
                                                              ) : (
                                                                <Plus className="w-3 h-3 shrink-0 opacity-60" />
                                                              )}
                                                              <span>{m}</span>
                                                            </button>
                                                          );
                                                        })}
                                                      </div>
                                                      {filteredFetched.length === 0 && (
                                                        <div
                                                          className="text-[11.5px] py-2 text-center"
                                                          style={{ color: "var(--text-muted)" }}
                                                        >
                                                          未匹配到「{searchText}」，按回车可直接添加该模型 ID
                                                        </div>
                                                      )}
                                                    </div>
                                                  </motion.div>
                                                )}
                                              </AnimatePresence>
                                            </div>

                                            <div className="grid grid-cols-2 gap-2 pt-0.5">
                                              <div className="space-y-1">
                                                <label
                                                  className="text-[11px] font-medium"
                                                  style={{ color: "var(--text-muted)" }}
                                                >
                                                  请求超时 (秒)
                                                </label>
                                                <input
                                                  type="number"
                                                  min={5}
                                                  max={600}
                                                  value={prov.timeoutSecs}
                                                  onChange={(e) =>
                                                    updateProvider(prov.uid, {
                                                      timeoutSecs: Number(e.target.value) || 120,
                                                    })
                                                  }
                                                  className="w-full h-8 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                                  style={{ borderColor: "var(--border-strong)" }}
                                                />
                                              </div>
                                              <div className="space-y-1">
                                                <label
                                                  className="text-[11px] font-medium"
                                                  style={{ color: "var(--text-muted)" }}
                                                >
                                                  最大并发（可选）
                                                </label>
                                                <input
                                                  type="number"
                                                  min={1}
                                                  max={64}
                                                  value={prov.maxConcurrency}
                                                  onChange={(e) =>
                                                    updateProvider(prov.uid, {
                                                      maxConcurrency: e.target.value,
                                                    })
                                                  }
                                                  placeholder="不限"
                                                  className="w-full h-8 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                                  style={{ borderColor: "var(--border-strong)" }}
                                                />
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

                            {providers.length === 0 && (
                              <div
                                className="px-4 py-6 rounded-xl border text-center text-[12.5px]"
                                style={{
                                  borderColor: "var(--border-hairline)",
                                  color: "var(--text-muted)",
                                }}
                              >
                                当前尚未配置任何 Provider，点击右上角「添加 Provider」开始配置
                              </div>
                            )}
                          </div>

                          <div
                            className="flex items-center gap-2 px-3 py-2 rounded-xl text-[11px] font-mono"
                            style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                          >
                            <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
                            <span className="truncate">
                              配置落盘至 {runtimeConfig.profilePatchPath || "profile.patch.toml"} · 密钥独立只写存入 0600 凭据库
                            </span>
                          </div>
                        </>
                      ) : (
                        <div
                          className="px-3 py-6 rounded-xl border text-[12.5px] text-center"
                          style={{
                            borderColor: "var(--border-hairline)",
                            color: "var(--text-muted)",
                          }}
                        >
                          请先在「运行参数」标签页连接运行中的 ai-harness serve 后端
                        </div>
                      )}
                    </motion.div>
                  )}

                  {activeTab === "runtime" && (
                    <motion.div
                      key="tab-runtime"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.16, ease: "easeOut" }}
                      className="space-y-4"
                    >
                      <div className="space-y-1.5">
                        <label
                          className="text-[11.5px] font-medium"
                          style={{ color: "var(--text-muted)" }}
                        >
                          RustAgent 后端地址（留空表示同源 /api）
                        </label>
                        <div className="flex gap-2">
                          <input
                            type="url"
                            value={baseDraft}
                            onChange={(e) => setBaseDraft(e.target.value)}
                            placeholder="http://127.0.0.1:8787"
                            className="flex-1 h-9 px-3 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                            style={{ borderColor: "var(--border-strong)" }}
                          />
                          <button
                            type="button"
                            onClick={() => void handleReconnect()}
                            disabled={saving}
                            className="h-9 px-3 rounded-xl border text-[12px] font-medium flex items-center gap-1.5 shrink-0"
                            style={{ borderColor: "var(--border-strong)" }}
                          >
                            <RefreshCw className="w-3.5 h-3.5" />
                            同步
                          </button>
                        </div>
                      </div>

                      {runtimeConfig && (
                        <>
                          <div className="grid grid-cols-2 gap-2.5">
                            <div className="space-y-1">
                              <label
                                className="text-[11.5px] font-medium"
                                style={{ color: "var(--text-muted)" }}
                              >
                                ReAct 单轮步数上限
                              </label>
                              <input
                                type="number"
                                min={1}
                                max={200}
                                value={maxSteps}
                                onChange={(e) => setMaxSteps(Number(e.target.value))}
                                className="w-full h-9 px-3 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                style={{ borderColor: "var(--border-strong)" }}
                              />
                            </div>
                            <div className="space-y-1">
                              <label
                                className="text-[11.5px] font-medium"
                                style={{ color: "var(--text-muted)" }}
                              >
                                Skills 目录（逗号分隔）
                              </label>
                              <input
                                type="text"
                                value={skillsDirs}
                                onChange={(e) => setSkillsDirs(e.target.value)}
                                placeholder="skills"
                                className="w-full h-9 px-3 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                style={{ borderColor: "var(--border-strong)" }}
                              />
                            </div>
                          </div>

                          <div
                            className="pt-2 border-t space-y-3"
                            style={{ borderColor: "var(--border-hairline)" }}
                          >
                            <div
                              className="text-[11.5px] font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              黑板调度器 (Blackboard Orchestrator)
                            </div>

                            <label
                              className="flex items-center justify-between px-3 py-2.5 rounded-xl border cursor-pointer"
                              style={{
                                borderColor: "var(--border-hairline)",
                                background: "var(--bg-subtle)",
                              }}
                            >
                              <div>
                                <div className="text-[12.5px] font-medium">
                                  启用首轮 Bootstrap 直探
                                </div>
                                <div
                                  className="text-[11px]"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  先尝试一次快速探测再进入 Reason / Explore 循环
                                </div>
                              </div>
                              <input
                                type="checkbox"
                                checked={dispatcher.bootstrapEnabled}
                                onChange={(e) =>
                                  setDispatcher({
                                    ...dispatcher,
                                    bootstrapEnabled: e.target.checked,
                                  })
                                }
                                className="w-4 h-4 accent-current"
                              />
                            </label>

                            <div className="grid grid-cols-2 gap-2.5">
                              <div className="space-y-1">
                                <label
                                  className="text-[11.5px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  最大迭代步数 (maxIterations)
                                </label>
                                <input
                                  type="number"
                                  min={1}
                                  max={200}
                                  value={dispatcher.maxIterations}
                                  onChange={(e) =>
                                    setDispatcher({
                                      ...dispatcher,
                                      maxIterations: Number(e.target.value) || 1,
                                    })
                                  }
                                  className="w-full h-9 px-3 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                  style={{ borderColor: "var(--border-strong)" }}
                                />
                              </div>
                              <div className="space-y-1">
                                <label
                                  className="text-[11.5px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  并发探索数 (maxParallelExplores)
                                </label>
                                <input
                                  type="number"
                                  min={1}
                                  max={16}
                                  value={dispatcher.maxParallelExplores}
                                  onChange={(e) =>
                                    setDispatcher({
                                      ...dispatcher,
                                      maxParallelExplores: Number(e.target.value) || 1,
                                    })
                                  }
                                  className="w-full h-9 px-3 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                  style={{ borderColor: "var(--border-strong)" }}
                                />
                              </div>
                            </div>

                            <div className="grid grid-cols-3 gap-2">
                              <div className="space-y-1">
                                <label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  Bootstrap 超时 (s)
                                </label>
                                <input
                                  type="number"
                                  min={10}
                                  value={dispatcher.bootstrapTimeoutSecs}
                                  onChange={(e) =>
                                    setDispatcher({
                                      ...dispatcher,
                                      bootstrapTimeoutSecs: Number(e.target.value) || 60,
                                    })
                                  }
                                  className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                  style={{ borderColor: "var(--border-strong)" }}
                                />
                              </div>
                              <div className="space-y-1">
                                <label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  Reason 超时 (s)
                                </label>
                                <input
                                  type="number"
                                  min={10}
                                  value={dispatcher.reasonTimeoutSecs}
                                  onChange={(e) =>
                                    setDispatcher({
                                      ...dispatcher,
                                      reasonTimeoutSecs: Number(e.target.value) || 60,
                                    })
                                  }
                                  className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                  style={{ borderColor: "var(--border-strong)" }}
                                />
                              </div>
                              <div className="space-y-1">
                                <label
                                  className="text-[11px] font-medium"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  Explore 超时 (s)
                                </label>
                                <input
                                  type="number"
                                  min={10}
                                  value={dispatcher.exploreTimeoutSecs}
                                  onChange={(e) =>
                                    setDispatcher({
                                      ...dispatcher,
                                      exploreTimeoutSecs: Number(e.target.value) || 120,
                                    })
                                  }
                                  className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12.5px] font-mono"
                                  style={{ borderColor: "var(--border-strong)" }}
                                />
                              </div>
                            </div>
                          </div>
                        </>
                      )}
                    </motion.div>
                  )}

                  {activeTab === "plugins" && (
                    <motion.div
                      key="tab-plugins"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.16, ease: "easeOut" }}
                      className="space-y-3"
                    >
                      {runtimeConfig ? (
                        <>
                          <div className="space-y-1.5">
                            {runtimeConfig.plugins.map((p) => {
                              const on = pluginToggles[p.id] ?? p.enabled;
                              return (
                                <label
                                  key={p.id}
                                  className="flex items-center justify-between px-3 py-2 rounded-xl border cursor-pointer transition-colors"
                                  style={{
                                    borderColor: "var(--border-hairline)",
                                    background: on ? "var(--bg-subtle)" : "transparent",
                                  }}
                                >
                                  <span className="text-[12.5px] font-mono">{p.id}</span>
                                  <input
                                    type="checkbox"
                                    checked={on}
                                    onChange={(e) =>
                                      setPluginToggles((prev) => ({
                                        ...prev,
                                        [p.id]: e.target.checked,
                                      }))
                                    }
                                    className="w-4 h-4 accent-current"
                                  />
                                </label>
                              );
                            })}
                          </div>

                          <div className="space-y-1.5 pt-1">
                            <div
                              className="flex items-center gap-1.5 text-[11.5px] font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              <Wrench className="w-3.5 h-3.5" />
                              <span>当前内核已挂载工具 ({runtimeConfig.loadedTools.length})</span>
                            </div>
                            {runtimeConfig.loadedTools.length > 0 ? (
                              <div className="flex flex-wrap gap-1.5">
                                {runtimeConfig.loadedTools.map((tool) => (
                                  <span
                                    key={tool}
                                    className="px-2 py-0.5 rounded-md text-[11px] font-mono"
                                    style={{
                                      background: "var(--bg-subtle)",
                                      color: "var(--text-secondary)",
                                    }}
                                  >
                                    {tool}
                                  </span>
                                ))}
                              </div>
                            ) : (
                              <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                                当前 Profile 未注册工具
                              </div>
                            )}
                          </div>

                          {lastReconcile && (
                            <div
                              className="px-3 py-2 rounded-xl text-[11.5px] font-mono"
                              style={{
                                background: "var(--bg-subtle)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              reconcile: +{lastReconcile.added.length} added · ↻
                              {lastReconcile.reloaded.length} reloaded · -
                              {lastReconcile.removed.length} removed
                            </div>
                          )}
                        </>
                      ) : (
                        <div
                          className="px-3 py-6 rounded-xl border text-[12.5px] text-center"
                          style={{
                            borderColor: "var(--border-hairline)",
                            color: "var(--text-muted)",
                          }}
                        >
                          未连接后端
                        </div>
                      )}
                    </motion.div>
                  )}

                  {activeTab === "kernel" && (
                    <motion.div
                      key="tab-kernel"
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.16, ease: "easeOut" }}
                      className="space-y-2.5"
                    >
                      {runtimeConfig?.kernelSlots?.length ? (
                        <>
                          <div className="space-y-1.5">
                            {runtimeConfig.kernelSlots.map((slot, idx) => (
                              <motion.div
                                key={slot.capability}
                                initial={{ opacity: 0, y: 6 }}
                                animate={{ opacity: 1, y: 0 }}
                                transition={{ delay: idx * 0.03, duration: 0.18 }}
                                className="flex items-center justify-between gap-3 px-3 py-2.5 rounded-xl border"
                                style={{
                                  borderColor: "var(--border-hairline)",
                                  background: slot.mounted ? "var(--bg-subtle)" : "transparent",
                                }}
                              >
                                <div className="min-w-0">
                                  <div className="flex items-center gap-2">
                                    <span
                                      className="w-2 h-2 rounded-full shrink-0"
                                      style={{
                                        background: slot.mounted ? "var(--status-run)" : "#dc2626",
                                      }}
                                    />
                                    <span className="font-mono text-[12.5px] font-medium">
                                      dyn {slot.capability}
                                    </span>
                                  </div>
                                  <div
                                    className="font-mono text-[11px] mt-0.5 pl-4"
                                    style={{ color: "var(--text-muted)" }}
                                  >
                                    {slot.pluginHint}
                                  </div>
                                </div>
                                <span
                                  className="font-mono text-[11px] px-2 py-0.5 rounded-md shrink-0 max-w-[200px] truncate"
                                  style={{
                                    background: "var(--bg-surface)",
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  {slot.detail}
                                </span>
                              </motion.div>
                            ))}
                          </div>
                          {lastReconcile && (
                            <div
                              className="px-3 py-2 rounded-xl text-[11.5px] font-mono"
                              style={{
                                background: "var(--bg-subtle)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              last reconcile: +{lastReconcile.added.length} added · ↻
                              {lastReconcile.reloaded.length} reloaded · -
                              {lastReconcile.removed.length} removed
                            </div>
                          )}
                        </>
                      ) : (
                        <div
                          className="px-3 py-6 rounded-xl border text-[12.5px] text-center"
                          style={{
                            borderColor: "var(--border-hairline)",
                            color: "var(--text-muted)",
                          }}
                        >
                          未连接后端
                        </div>
                      )}
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>
            </Tabs.Root>

            <div
              className="shrink-0 pt-3 border-t"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div className="flex justify-end gap-2">
                <Dialog.Close
                  className="h-8 px-3.5 rounded-lg border text-[12.5px]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  关闭
                </Dialog.Close>
                <motion.button
                  type="button"
                  whileTap={{ scale: 0.97 }}
                  disabled={saving || !connected || !runtimeConfig}
                  onClick={() => void handleHotReconcile()}
                  className="h-8 px-4 rounded-lg text-[12.5px] font-medium disabled:opacity-40"
                  style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                >
                  {saving ? "保存并热重载中…" : "应用并持久化"}
                </motion.button>
              </div>
            </div>
          </motion.div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
