import { useEffect, useState } from "react";
import { Dialog } from "@base-ui/react/dialog";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  ChevronDown,
  Cpu,
  Eye,
  EyeOff,
  Image as ImageIcon,
  KeyRound,
  Layers,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { toast } from "./GlobalToaster";
import type {
  CredentialInfo,
  DiscoveredModelInfo,
  DispatcherTunables,
  ModelLimits,
  ModelModality,
  ProviderEntryPatch,
  ProviderEntryView,
} from "../types/protocol";

interface ConnectionDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

type SettingsTab = "providers" | "runtime" | "plugins" | "kernel";

interface ModelLimitsDraft {
  contextWindow: string;
  maxOutputTokens: string;
}

interface ProviderDraft {
  uid: string;
  name: string;
  preset: string;
  baseUrl: string;
  models: string[];
  modelModalities: Record<string, ModelModality[]>;
  modelLimits: Record<string, ModelLimitsDraft>;
  defaultModel: string;
  apiKeyEnv: string;
  timeoutSecs: number;
  maxConcurrency: string;
  credential: CredentialInfo;
}

const CONTEXT_WINDOW_PRESETS: { label: string; value: number }[] = [
  { label: "128K", value: 131_072 },
  { label: "256K", value: 262_144 },
  { label: "1M", value: 1_048_576 },
  { label: "4M", value: 4_194_304 },
];

const MAX_OUTPUT_PRESETS: { label: string; value: number }[] = [
  { label: "8K", value: 8_192 },
  { label: "32K", value: 32_768 },
  { label: "64K", value: 65_536 },
  { label: "128K", value: 131_072 },
  { label: "256K", value: 262_144 },
];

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

const NAV_ITEMS: {
  id: SettingsTab;
  label: string;
  shortLabel: string;
  desc: string;
  Icon: typeof Cpu;
}[] = [
  {
    id: "providers",
    label: "模型与 Provider",
    shortLabel: "模型",
    desc: "配置 OpenAI 兼容端点、API Key 与各模型容量、多模态参数",
    Icon: Cpu,
  },
  {
    id: "runtime",
    label: "运行与连接",
    shortLabel: "运行",
    desc: "管理后端服务地址、ReAct 步数上限与黑板调度参数",
    Icon: SlidersHorizontal,
  },
  {
    id: "plugins",
    label: "插件与工具",
    shortLabel: "插件",
    desc: "启停内核插件并查看当前已挂载的工具清单",
    Icon: Wrench,
  },
  {
    id: "kernel",
    label: "内核槽位",
    shortLabel: "槽位",
    desc: "查看当前微内核各能力槽位的挂载状态与实现",
    Icon: Layers,
  },
];

const SPRING_FAST = { type: "spring" as const, stiffness: 480, damping: 34 };
const SPRING_SWITCH = { type: "spring" as const, stiffness: 520, damping: 32 };

function ToggleSwitch({
  checked,
  onChange,
  ariaLabel,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  ariaLabel?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      onClick={() => onChange(!checked)}
      className="w-9 h-5 rounded-full p-0.5 flex items-center shrink-0 transition-colors duration-150 cursor-pointer"
      style={{
        background: checked ? "var(--accent-solid)" : "var(--border-strong)",
        justifyContent: checked ? "flex-end" : "flex-start",
      }}
    >
      <motion.span
        layout
        transition={SPRING_SWITCH}
        className="w-4 h-4 rounded-full shadow-sm"
        style={{
          background: checked ? "var(--accent-solid-text)" : "var(--bg-surface)",
        }}
      />
    </button>
  );
}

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

function parsePositiveInt(raw?: string): number | undefined {
  if (!raw) return undefined;
  const cleaned = raw.replace(/[,_\s]/g, "");
  if (!/^\d+$/.test(cleaned)) return undefined;
  const parsed = Number(cleaned);
  if (!Number.isSafeInteger(parsed) || parsed <= 0 || parsed > 4_294_967_295) {
    return undefined;
  }
  return parsed;
}

function formatTokenShort(tokens: number): string {
  if (tokens >= 1_048_576 && tokens % 1_048_576 === 0) {
    return `${tokens / 1_048_576}M`;
  }
  if (tokens >= 1_000_000 && tokens % 1_000_000 === 0) {
    return `${tokens / 1_000_000}M`;
  }
  if (tokens >= 1_000_000) {
    return `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  }
  if (tokens >= 1024 && tokens % 1024 === 0) {
    return `${tokens / 1024}K`;
  }
  if (tokens >= 1000) {
    return `${(tokens / 1000).toFixed(1).replace(/\.0$/, "")}K`;
  }
  return `${tokens}`;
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
    const modelLimits: Record<string, ModelLimitsDraft> = {};
    const existingLimits = entry.modelLimits ?? {};
    for (const [m, lim] of Object.entries(existingLimits)) {
      modelLimits[m] = {
        contextWindow:
          typeof lim?.contextWindow === "number" && lim.contextWindow > 0
            ? String(lim.contextWindow)
            : "",
        maxOutputTokens:
          typeof lim?.maxOutputTokens === "number" && lim.maxOutputTokens > 0
            ? String(lim.maxOutputTokens)
            : "",
      };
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
      modelLimits,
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
  const [expandedModelKey, setExpandedModelKey] = useState<string | null>(null);
  const [showAddPicker, setShowAddPicker] = useState(false);

  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [keyVisible, setKeyVisible] = useState<Record<string, boolean>>({});
  const [keySaving, setKeySaving] = useState<Record<string, boolean>>({});
  const [discoveredModels, setDiscoveredModels] = useState<Record<string, string[]>>({});
  const [discoveredDetails, setDiscoveredDetails] = useState<
    Record<string, Record<string, DiscoveredModelInfo>>
  >({});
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
      setExpandedModelKey(null);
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
    const meta = discoveredDetails[uid]?.[clean];
    setProviders((prev) =>
      prev.map((p) => {
        if (p.uid !== uid) return p;
        const exists = p.models.includes(clean);
        const models = exists ? p.models.filter((m) => m !== clean) : [...p.models, clean];
        const modelModalities = { ...p.modelModalities };
        if (!exists && !modelModalities[clean]) {
          modelModalities[clean] =
            meta?.inputModalities && meta.inputModalities.length > 0
              ? normalizeModalities(meta.inputModalities)
              : inferDefaultModalities(clean);
        }
        const modelLimits = { ...p.modelLimits };
        if (!exists && meta && (meta.contextWindow || meta.maxOutputTokens)) {
          const existingLim = modelLimits[clean] ?? {
            contextWindow: "",
            maxOutputTokens: "",
          };
          modelLimits[clean] = {
            contextWindow:
              existingLim.contextWindow ||
              (meta.contextWindow ? String(meta.contextWindow) : ""),
            maxOutputTokens:
              existingLim.maxOutputTokens ||
              (meta.maxOutputTokens ? String(meta.maxOutputTokens) : ""),
          };
        }
        return { ...p, models, modelModalities, modelLimits };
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

  const updateModelLimits = (
    uid: string,
    modelId: string,
    patch: Partial<ModelLimitsDraft>,
  ) => {
    setProviders((prev) =>
      prev.map((p) => {
        if (p.uid !== uid) return p;
        const current = p.modelLimits[modelId] ?? {
          contextWindow: "",
          maxOutputTokens: "",
        };
        return {
          ...p,
          modelLimits: {
            ...p.modelLimits,
            [modelId]: { ...current, ...patch },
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
      modelLimits: {},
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
    toast.info(`已新建 Provider「${nextName}」`, "填入 API Key 并勾选模型后点击「应用」即可生效");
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
      const detailMap: Record<string, DiscoveredModelInfo> = {};
      for (const item of res.details ?? []) {
        if (item?.id) detailMap[item.id] = item;
      }
      setDiscoveredModels((prev) => ({ ...prev, [prov.uid]: res.models }));
      setDiscoveredDetails((prev) => ({ ...prev, [prov.uid]: detailMap }));

      let backfilledCount = 0;
      for (const m of prov.models) {
        const meta = detailMap[m];
        if (!meta) continue;
        const curLim = prov.modelLimits[m];
        const canFillCtx = !curLim?.contextWindow && !!meta.contextWindow;
        const canFillOut = !curLim?.maxOutputTokens && !!meta.maxOutputTokens;
        const canFillImg =
          !!meta.inputModalities?.includes("image") &&
          !normalizeModalities(prov.modelModalities[m]).includes("image");
        if (canFillCtx || canFillOut || canFillImg) {
          backfilledCount += 1;
        }
      }

      if (Object.keys(detailMap).length > 0) {
        setProviders((prev) =>
          prev.map((p) => {
            if (p.uid !== prov.uid) return p;
            let changed = false;
            const nextLimits = { ...p.modelLimits };
            const nextModalities = { ...p.modelModalities };
            for (const m of p.models) {
              const meta = detailMap[m];
              if (!meta) continue;
              const curLim = nextLimits[m] ?? {
                contextWindow: "",
                maxOutputTokens: "",
              };
              const nextCtx =
                curLim.contextWindow ||
                (meta.contextWindow ? String(meta.contextWindow) : "");
              const nextOut =
                curLim.maxOutputTokens ||
                (meta.maxOutputTokens ? String(meta.maxOutputTokens) : "");
              if (nextCtx !== curLim.contextWindow || nextOut !== curLim.maxOutputTokens) {
                nextLimits[m] = { contextWindow: nextCtx, maxOutputTokens: nextOut };
                changed = true;
              }
              if (
                meta.inputModalities?.includes("image") &&
                !normalizeModalities(nextModalities[m]).includes("image")
              ) {
                nextModalities[m] = ["text", "image"];
                changed = true;
              }
            }
            return changed
              ? { ...p, modelLimits: nextLimits, modelModalities: nextModalities }
              : p;
          }),
        );
      }

      const metaCount = Object.values(detailMap).filter(
        (d) => d.contextWindow || d.maxOutputTokens,
      ).length;
      if (res.models.length > 0) {
        const descParts: string[] = [];
        if (metaCount > 0) descParts.push(`含 ${metaCount} 个容量元数据`);
        if (backfilledCount > 0) descParts.push(`已自动补全 ${backfilledCount} 个已选模型`);
        toast.success(
          `拉取到 ${res.models.length} 个模型`,
          descParts.length > 0 ? descParts.join("，") : "可用搜索框筛选并点击勾选",
        );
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
      const modelLimits: Record<string, ModelLimits> = {};
      for (const m of p.models) {
        modelModalities[m] = normalizeModalities(p.modelModalities[m]);
        const lim = p.modelLimits[m];
        if (lim) {
          const contextWindow = parsePositiveInt(lim.contextWindow);
          const maxOutputTokens = parsePositiveInt(lim.maxOutputTokens);
          if (contextWindow !== undefined || maxOutputTokens !== undefined) {
            modelLimits[m] = {
              ...(contextWindow !== undefined ? { contextWindow } : {}),
              ...(maxOutputTokens !== undefined ? { maxOutputTokens } : {}),
            };
          }
        }
      }
      return {
        name: p.name.trim(),
        preset: p.preset.trim() || undefined,
        baseUrl: p.baseUrl.trim() || undefined,
        defaultModel: effectiveDefault || undefined,
        models: p.models,
        modelModalities,
        modelLimits,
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
      toast.success("配置已完成热重载", "已由 Harness 安全托管，可在主界面随时切换模型");
    } else {
      toast.error(res.error ?? "热更新失败");
    }
  };

  const activeMeta = NAV_ITEMS.find((n) => n.id === activeTab) ?? NAV_ITEMS[0];
  const badgeForTab = (id: SettingsTab): string => {
    if (!runtimeConfig) return "";
    if (id === "providers") return String(providers.length);
    if (id === "plugins") return String(runtimeConfig.loadedTools.length);
    if (id === "kernel") return String(runtimeConfig.kernelSlots?.length ?? 0);
    return "";
  };

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="bui-dialog-backdrop z-40" />
        <Dialog.Popup className="bui-dialog-popup popover-surface z-50 w-[94vw] max-w-[780px] h-[min(580px,88vh)] rounded-[20px] flex flex-col sm:flex-row overflow-hidden outline-none">
          {/* Left Navigation Rail (Desktop vertical / Mobile horizontal) */}
          <aside
            className="sm:w-[208px] shrink-0 p-2.5 sm:p-3 flex flex-col border-b sm:border-b-0 sm:border-r select-none"
            style={{
              background: "var(--bg-canvas)",
              borderColor: "var(--border-hairline)",
            }}
          >
            <div className="hidden sm:block px-2.5 pt-1 pb-3">
              <Dialog.Title className="text-[14px] font-semibold tracking-tight">
                运行期设置
              </Dialog.Title>
              <div
                className="text-[11px] mt-0.5 flex items-center gap-1.5"
                style={{ color: "var(--text-muted)" }}
              >
                <span
                  className="w-1.5 h-1.5 rounded-full shrink-0"
                  style={{ background: connected ? "var(--status-run)" : "#dc2626" }}
                />
                <span className="truncate">{connected ? "已连接本地内核" : "未连接后端"}</span>
              </div>
            </div>

            <nav className="flex sm:flex-col gap-1 overflow-x-auto sm:overflow-visible thin-scroll flex-1">
              {NAV_ITEMS.map(({ id, label, shortLabel, Icon }) => {
                const selected = activeTab === id;
                const badge = badgeForTab(id);
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setActiveTab(id)}
                    className="relative z-10 px-2.5 py-2 rounded-[10px] flex items-center gap-2.5 text-[12.5px] sm:text-[13px] transition-colors shrink-0 sm:w-full text-left outline-none"
                    style={{
                      color: selected ? "var(--text-primary)" : "var(--text-secondary)",
                      fontWeight: selected ? 500 : 400,
                    }}
                  >
                    {selected && (
                      <motion.span
                        layoutId="settings-nav-pill"
                        transition={SPRING_FAST}
                        className="absolute inset-0 rounded-[10px] -z-10"
                        style={{
                          background: "var(--bg-active)",
                        }}
                      />
                    )}
                    <Icon className="w-4 h-4 shrink-0 opacity-85" />
                    <span className="hidden sm:inline flex-1 truncate">{label}</span>
                    <span className="sm:hidden">{shortLabel}</span>
                    {badge && (
                      <span
                        className="hidden sm:inline text-[10.5px] font-mono"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {badge}
                      </span>
                    )}
                  </button>
                );
              })}
            </nav>

            <div
              className="hidden sm:flex items-center gap-1.5 pt-2.5 mt-2 border-t px-2 text-[10.5px] font-mono"
              style={{
                borderColor: "var(--border-hairline)",
                color: "var(--text-muted)",
              }}
            >
              <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
              <span className="truncate">
                {runtimeConfig?.profilePatchPath || "profile.patch.toml"}
              </span>
            </div>
          </aside>

          {/* Right Detail Area */}
          <div className="flex-1 min-w-0 min-h-0 flex flex-col">
            {/* Section Header */}
            <div
              className="px-5 py-3.5 border-b flex items-center justify-between gap-3 shrink-0"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div className="min-w-0">
                <div className="text-[14.5px] font-semibold tracking-tight truncate">
                  {activeMeta.label}
                </div>
                <Dialog.Description
                  className="text-[11.5px] mt-0.5 truncate"
                  style={{ color: "var(--text-muted)" }}
                >
                  {activeMeta.desc}
                </Dialog.Description>
              </div>
              <Dialog.Close
                className="bui-icon-btn w-7 h-7 flex items-center justify-center shrink-0"
                aria-label="关闭设置"
              >
                <X className="w-4 h-4" />
              </Dialog.Close>
            </div>

            {/* Scrollable Body with Animated Section Switching */}
            <div className="flex-1 min-h-0 overflow-y-auto thin-scroll px-5 py-4">
              <AnimatePresence mode="wait" initial={false}>
                {activeTab === "providers" && (
                  <motion.div
                    key="tab-providers"
                    initial={{ opacity: 0, y: 6 }}
                    animate={{ opacity: 1, y: 0 }}
                    exit={{ opacity: 0, y: -4 }}
                    transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
                    className="space-y-3"
                  >
                    {runtimeConfig ? (
                      <>
                        <div className="flex items-center justify-between gap-2">
                          <span
                            className="text-[12px] font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            已配置 Provider ({providers.length})
                          </span>
                          <motion.button
                            type="button"
                            whileTap={{ scale: 0.97 }}
                            onClick={() => setShowAddPicker((v) => !v)}
                            className="h-7 px-2.5 rounded-lg border text-[12px] font-medium inline-flex items-center gap-1 transition-colors"
                            style={{
                              borderColor: "var(--border-strong)",
                              background: showAddPicker ? "var(--bg-subtle)" : "var(--bg-surface)",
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
                              transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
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
                              const fetchedMeta = discoveredDetails[prov.uid] ?? {};
                              const searchText = modelSearch[prov.uid] ?? "";
                              const searchLower = searchText.trim().toLowerCase();
                              const filteredFetched = searchLower
                                ? fetched.filter(
                                    (m) =>
                                      m.toLowerCase().includes(searchLower) ||
                                      (fetchedMeta[m]?.name ?? "")
                                        .toLowerCase()
                                        .includes(searchLower),
                                  )
                                : fetched;
                              const hasKeyReady = cred.configured || draftKey.trim().length > 0;

                              return (
                                <motion.div
                                  key={prov.uid}
                                  layout
                                  initial={{ opacity: 0, y: 8 }}
                                  animate={{ opacity: 1, y: 0 }}
                                  exit={{ opacity: 0, scale: 0.97 }}
                                  transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
                                  className="rounded-xl border overflow-hidden transition-colors"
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
                                          {prov.models.length} 模型
                                        </span>
                                      </div>
                                      <div
                                        className="text-[11px] font-mono mt-0.5 flex items-center gap-1.5 flex-wrap"
                                        style={{ color: "var(--text-muted)" }}
                                      >
                                        <span
                                          className="w-1.5 h-1.5 rounded-full"
                                          style={{
                                            background: hasKeyReady
                                              ? "var(--status-run)"
                                              : "var(--status-wait)",
                                          }}
                                        />
                                        <span>
                                          {draftKey.trim()
                                            ? "已输入新密钥（点下方「应用」生效）"
                                            : cred.source === "store"
                                              ? `已加密保存 · ${cred.maskedPreview ?? "••••"}`
                                              : cred.source === "env"
                                                ? "已由 Harness 托管"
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
                                        transition={{ duration: 0.2, ease: [0.22, 1, 0.36, 1] }}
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
                                                className="w-full h-8 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                                style={{ borderColor: "var(--border-strong)" }}
                                              />
                                            </div>
                                            <motion.button
                                              type="button"
                                              whileTap={{ scale: 0.96 }}
                                              onClick={() =>
                                                handleRemoveProvider(prov.uid, prov.name)
                                              }
                                              className="h-8 px-2.5 rounded-lg border text-[11.5px] flex items-center gap-1 hover:opacity-80 shrink-0"
                                              style={{
                                                borderColor: "var(--border-hairline)",
                                                color: "#dc2626",
                                              }}
                                            >
                                              <Trash2 className="w-3.5 h-3.5" />
                                              移除
                                            </motion.button>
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
                                              className="w-full h-8 px-2.5 rounded-lg border bg-transparent outline-none text-[12px] font-mono"
                                              style={{ borderColor: "var(--border-strong)" }}
                                            />
                                          </div>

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
                                              className="flex items-center h-8 px-2.5 rounded-lg border"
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
                                                    : "输入 API Key（只写存入本地 0600 凭据库）"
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

                                          <div className="space-y-2">
                                            <div className="flex items-center justify-between gap-2">
                                              <label
                                                className="text-[11px] font-medium"
                                                style={{ color: "var(--text-muted)" }}
                                              >
                                                可用模型清单 ({prov.models.length})
                                              </label>
                                              <motion.button
                                                type="button"
                                                whileTap={{ scale: 0.97 }}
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
                                              </motion.button>
                                            </div>

                                            {prov.models.length > 0 && (
                                              <div className="space-y-1.5">
                                                <AnimatePresence initial={false}>
                                                  {prov.models.map((m) => {
                                                    const mods = normalizeModalities(
                                                      prov.modelModalities[m],
                                                    );
                                                    const hasImage = mods.includes("image");
                                                    const limDraft = prov.modelLimits[m] ?? {
                                                      contextWindow: "",
                                                      maxOutputTokens: "",
                                                    };
                                                    const ctxVal = parsePositiveInt(
                                                      limDraft.contextWindow,
                                                    );
                                                    const outVal = parsePositiveInt(
                                                      limDraft.maxOutputTokens,
                                                    );
                                                    const hasLimitConflict =
                                                      ctxVal !== undefined &&
                                                      outVal !== undefined &&
                                                      outVal > ctxVal;
                                                    const modelKey = `${prov.uid}::${m}`;
                                                    const isModelOpen =
                                                      expandedModelKey === modelKey;

                                                    return (
                                                      <motion.div
                                                        key={m}
                                                        layout
                                                        initial={{ opacity: 0, y: 4 }}
                                                        animate={{ opacity: 1, y: 0 }}
                                                        exit={{ opacity: 0, height: 0 }}
                                                        transition={{ duration: 0.14 }}
                                                        className="rounded-lg border overflow-hidden transition-colors"
                                                        style={{
                                                          borderColor: isModelOpen
                                                            ? "var(--border-strong)"
                                                            : "var(--border-hairline)",
                                                          background: "var(--bg-surface)",
                                                        }}
                                                      >
                                                        {/* Compact Model Row */}
                                                        <div className="flex items-center justify-between gap-2 px-2.5 py-1.5">
                                                          <button
                                                            type="button"
                                                            onClick={() =>
                                                              setExpandedModelKey(
                                                                isModelOpen ? null : modelKey,
                                                              )
                                                            }
                                                            className="min-w-0 flex-1 flex items-center gap-1.5 text-left outline-none"
                                                          >
                                                            <motion.span
                                                              animate={{
                                                                rotate: isModelOpen ? 180 : 0,
                                                              }}
                                                              transition={{ duration: 0.15 }}
                                                              className="shrink-0"
                                                              style={{
                                                                color: "var(--text-muted)",
                                                              }}
                                                            >
                                                              <ChevronDown className="w-3.5 h-3.5" />
                                                            </motion.span>
                                                            <span className="text-[11.5px] font-mono font-medium truncate">
                                                              {m}
                                                            </span>
                                                          </button>

                                                          <div className="flex items-center gap-1.5 shrink-0">
                                                            {ctxVal !== undefined && (
                                                              <span
                                                                className="px-1.5 py-0.5 rounded text-[10px] font-mono tabular-nums"
                                                                style={{
                                                                  background: "var(--bg-subtle)",
                                                                  color: "var(--text-secondary)",
                                                                }}
                                                                title={`上下文窗口: ${ctxVal.toLocaleString()} tokens`}
                                                              >
                                                                {formatTokenShort(ctxVal)} ctx
                                                              </span>
                                                            )}
                                                            {outVal !== undefined && (
                                                              <span
                                                                className="px-1.5 py-0.5 rounded text-[10px] font-mono tabular-nums"
                                                                style={{
                                                                  background: "var(--bg-subtle)",
                                                                  color: hasLimitConflict
                                                                    ? "#b45309"
                                                                    : "var(--text-muted)",
                                                                }}
                                                                title={`最大输出: ${outVal.toLocaleString()} tokens`}
                                                              >
                                                                {formatTokenShort(outVal)} out
                                                              </span>
                                                            )}
                                                            {hasImage && (
                                                              <span
                                                                className="inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded text-[10px] font-medium"
                                                                style={{
                                                                  background: "var(--bg-active)",
                                                                  color: "var(--text-primary)",
                                                                }}
                                                                title="已开启图像输入"
                                                              >
                                                                <ImageIcon className="w-2.5 h-2.5" />
                                                                <span>图像</span>
                                                              </span>
                                                            )}
                                                            <button
                                                              type="button"
                                                              onClick={() =>
                                                                setExpandedModelKey(
                                                                  isModelOpen ? null : modelKey,
                                                                )
                                                              }
                                                              className="px-1.5 py-0.5 rounded text-[10.5px] border transition-colors hover:opacity-90"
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
                                                              onClick={() => {
                                                                if (isModelOpen) {
                                                                  setExpandedModelKey(null);
                                                                }
                                                                toggleModelEnabled(prov.uid, m);
                                                              }}
                                                              className="p-0.5 opacity-60 hover:opacity-100"
                                                              aria-label={`移除模型 ${m}`}
                                                            >
                                                              <X className="w-3.5 h-3.5" />
                                                            </button>
                                                          </div>
                                                        </div>

                                                        {/* Collapsible DeepSeek-Harness-Style Model Options */}
                                                        <AnimatePresence initial={false}>
                                                          {isModelOpen && (
                                                            <motion.div
                                                              key={`${modelKey}-opts`}
                                                              initial={{ height: 0, opacity: 0 }}
                                                              animate={{
                                                                height: "auto",
                                                                opacity: 1,
                                                              }}
                                                              exit={{ height: 0, opacity: 0 }}
                                                              transition={{
                                                                duration: 0.18,
                                                                ease: [0.22, 1, 0.36, 1],
                                                              }}
                                                              className="overflow-hidden"
                                                            >
                                                              <div
                                                                className="px-3 pb-3 pt-2.5 border-t space-y-3"
                                                                style={{
                                                                  borderColor:
                                                                    "var(--border-hairline)",
                                                                  background: "var(--bg-subtle)",
                                                                }}
                                                              >
                                                                {/* Capacity Inputs (2-Column Grid) */}
                                                                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                                                                  {/* Context Window */}
                                                                  <div className="space-y-1.5">
                                                                    <div className="flex items-center justify-between gap-1">
                                                                      <label
                                                                        className="text-[11px] font-medium"
                                                                        style={{
                                                                          color: "var(--text-secondary)",
                                                                        }}
                                                                      >
                                                                        上下文窗口 (tokens)
                                                                      </label>
                                                                      <span
                                                                        className="text-[10.5px] font-mono tabular-nums"
                                                                        style={{
                                                                          color: "var(--text-muted)",
                                                                        }}
                                                                      >
                                                                        {ctxVal !== undefined
                                                                          ? `${formatTokenShort(ctxVal)} (${ctxVal.toLocaleString()})`
                                                                          : "默认 128K"}
                                                                      </span>
                                                                    </div>
                                                                    <input
                                                                      type="text"
                                                                      inputMode="numeric"
                                                                      value={limDraft.contextWindow}
                                                                      onChange={(e) =>
                                                                        updateModelLimits(
                                                                          prov.uid,
                                                                          m,
                                                                          {
                                                                            contextWindow:
                                                                              e.target.value.replace(
                                                                                /[^0-9]/g,
                                                                                "",
                                                                              ),
                                                                          },
                                                                        )
                                                                      }
                                                                      placeholder="例如 1048576 (1M) 或 4194304 (4M)"
                                                                      className="w-full h-8 px-2.5 rounded-lg border outline-none text-[11.5px] font-mono tabular-nums"
                                                                      style={{
                                                                        borderColor:
                                                                          "var(--border-strong)",
                                                                        background:
                                                                          "var(--bg-surface)",
                                                                      }}
                                                                    />
                                                                    <div className="flex flex-wrap gap-1">
                                                                      {CONTEXT_WINDOW_PRESETS.map(
                                                                        (preset) => {
                                                                          const active =
                                                                            ctxVal === preset.value;
                                                                          return (
                                                                            <motion.button
                                                                              key={preset.label}
                                                                              type="button"
                                                                              whileTap={{
                                                                                scale: 0.94,
                                                                              }}
                                                                              onClick={() =>
                                                                                updateModelLimits(
                                                                                  prov.uid,
                                                                                  m,
                                                                                  {
                                                                                    contextWindow:
                                                                                      String(
                                                                                        preset.value,
                                                                                      ),
                                                                                  },
                                                                                )
                                                                              }
                                                                              className="px-1.5 py-0.5 rounded text-[10px] font-mono border transition-colors"
                                                                              style={{
                                                                                borderColor: active
                                                                                  ? "var(--accent-solid)"
                                                                                  : "var(--border-hairline)",
                                                                                background: active
                                                                                  ? "var(--accent-solid)"
                                                                                  : "var(--bg-surface)",
                                                                                color: active
                                                                                  ? "var(--accent-solid-text)"
                                                                                  : "var(--text-secondary)",
                                                                              }}
                                                                            >
                                                                              {preset.label}
                                                                            </motion.button>
                                                                          );
                                                                        },
                                                                      )}
                                                                    </div>
                                                                  </div>

                                                                  {/* Max Output Tokens */}
                                                                  <div className="space-y-1.5">
                                                                    <div className="flex items-center justify-between gap-1">
                                                                      <label
                                                                        className="text-[11px] font-medium"
                                                                        style={{
                                                                          color: "var(--text-secondary)",
                                                                        }}
                                                                      >
                                                                        最大输出 token 数
                                                                      </label>
                                                                      <span
                                                                        className="text-[10.5px] font-mono tabular-nums"
                                                                        style={{
                                                                          color: "var(--text-muted)",
                                                                        }}
                                                                      >
                                                                        {outVal !== undefined
                                                                          ? `${formatTokenShort(outVal)} (${outVal.toLocaleString()})`
                                                                          : "跟随上游"}
                                                                      </span>
                                                                    </div>
                                                                    <input
                                                                      type="text"
                                                                      inputMode="numeric"
                                                                      value={
                                                                        limDraft.maxOutputTokens
                                                                      }
                                                                      onChange={(e) =>
                                                                        updateModelLimits(
                                                                          prov.uid,
                                                                          m,
                                                                          {
                                                                            maxOutputTokens:
                                                                              e.target.value.replace(
                                                                                /[^0-9]/g,
                                                                                "",
                                                                              ),
                                                                          },
                                                                        )
                                                                      }
                                                                      placeholder="留空则不限制，例如 65536"
                                                                      className="w-full h-8 px-2.5 rounded-lg border outline-none text-[11.5px] font-mono tabular-nums"
                                                                      style={{
                                                                        borderColor: hasLimitConflict
                                                                          ? "#d97706"
                                                                          : "var(--border-strong)",
                                                                        background:
                                                                          "var(--bg-surface)",
                                                                      }}
                                                                    />
                                                                    <div className="flex flex-wrap gap-1">
                                                                      {MAX_OUTPUT_PRESETS.map(
                                                                        (preset) => {
                                                                          const active =
                                                                            outVal === preset.value;
                                                                          return (
                                                                            <motion.button
                                                                              key={preset.label}
                                                                              type="button"
                                                                              whileTap={{
                                                                                scale: 0.94,
                                                                              }}
                                                                              onClick={() =>
                                                                                updateModelLimits(
                                                                                  prov.uid,
                                                                                  m,
                                                                                  {
                                                                                    maxOutputTokens:
                                                                                      String(
                                                                                        preset.value,
                                                                                      ),
                                                                                  },
                                                                                )
                                                                              }
                                                                              className="px-1.5 py-0.5 rounded text-[10px] font-mono border transition-colors"
                                                                              style={{
                                                                                borderColor: active
                                                                                  ? "var(--accent-solid)"
                                                                                  : "var(--border-hairline)",
                                                                                background: active
                                                                                  ? "var(--accent-solid)"
                                                                                  : "var(--bg-surface)",
                                                                                color: active
                                                                                  ? "var(--accent-solid-text)"
                                                                                  : "var(--text-secondary)",
                                                                              }}
                                                                            >
                                                                              {preset.label}
                                                                            </motion.button>
                                                                          );
                                                                        },
                                                                      )}
                                                                    </div>
                                                                  </div>
                                                                </div>

                                                                {hasLimitConflict && (
                                                                  <div
                                                                    className="text-[11px] px-2.5 py-1.5 rounded-lg border"
                                                                    style={{
                                                                      borderColor:
                                                                        "rgba(217, 119, 6, 0.35)",
                                                                      background:
                                                                        "rgba(217, 119, 6, 0.08)",
                                                                      color: "#b45309",
                                                                    }}
                                                                  >
                                                                    最大输出 token 数已超过上下文窗口，请确认上游模型上限
                                                                  </div>
                                                                )}

                                                                {/* Input Types Row (below capacity fields, matching DeepSeek Harness) */}
                                                                <div
                                                                  className="pt-2 border-t flex items-center justify-between gap-2 flex-wrap"
                                                                  style={{
                                                                    borderColor:
                                                                      "var(--border-hairline)",
                                                                  }}
                                                                >
                                                                  <div className="flex items-center gap-2">
                                                                    <span
                                                                      className="text-[11px] font-medium"
                                                                      style={{
                                                                        color: "var(--text-muted)",
                                                                      }}
                                                                    >
                                                                      输入模态
                                                                    </span>
                                                                    <span
                                                                      className="px-2 py-0.5 rounded-md text-[10.5px] font-medium select-none border"
                                                                      style={{
                                                                        borderColor:
                                                                          "var(--border-hairline)",
                                                                        background:
                                                                          "var(--bg-surface)",
                                                                        color: "var(--text-secondary)",
                                                                      }}
                                                                    >
                                                                      文本
                                                                    </span>
                                                                    <motion.button
                                                                      type="button"
                                                                      whileTap={{ scale: 0.94 }}
                                                                      onClick={() =>
                                                                        toggleModelImageModality(
                                                                          prov.uid,
                                                                          m,
                                                                        )
                                                                      }
                                                                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[10.5px] font-medium border transition-colors"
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
                                                                      title={
                                                                        hasImage
                                                                          ? "已开启图像输入"
                                                                          : "点击开启图像输入（视觉模型）"
                                                                      }
                                                                    >
                                                                      <ImageIcon className="w-3 h-3" />
                                                                      <span>图像</span>
                                                                    </motion.button>
                                                                  </div>
                                                                  <div className="flex items-center gap-2.5">
                                                                    {fetchedMeta[m] &&
                                                                      (fetchedMeta[m].contextWindow ||
                                                                        fetchedMeta[m].maxOutputTokens) && (
                                                                        <button
                                                                          type="button"
                                                                          onClick={() => {
                                                                            const meta = fetchedMeta[m];
                                                                            if (!meta) return;
                                                                            updateModelLimits(
                                                                              prov.uid,
                                                                              m,
                                                                              {
                                                                                ...(meta.contextWindow
                                                                                  ? {
                                                                                      contextWindow:
                                                                                        String(
                                                                                          meta.contextWindow,
                                                                                        ),
                                                                                    }
                                                                                  : {}),
                                                                                ...(meta.maxOutputTokens
                                                                                  ? {
                                                                                      maxOutputTokens:
                                                                                        String(
                                                                                          meta.maxOutputTokens,
                                                                                        ),
                                                                                    }
                                                                                  : {}),
                                                                              },
                                                                            );
                                                                            if (
                                                                              meta.inputModalities &&
                                                                              meta.inputModalities
                                                                                .length > 0
                                                                            ) {
                                                                              updateProvider(
                                                                                prov.uid,
                                                                                {
                                                                                  modelModalities: {
                                                                                    ...prov.modelModalities,
                                                                                    [m]: normalizeModalities(
                                                                                      meta.inputModalities,
                                                                                    ),
                                                                                  },
                                                                                },
                                                                              );
                                                                            }
                                                                          }}
                                                                          className="text-[10.5px] font-medium hover:opacity-80"
                                                                          style={{
                                                                            color: "var(--text-secondary)",
                                                                          }}
                                                                          title={`同步接口返回的容量与模态元数据${
                                                                            fetchedMeta[m].contextWindow
                                                                              ? ` · 上下文 ${formatTokenShort(fetchedMeta[m].contextWindow)}`
                                                                              : ""
                                                                          }${
                                                                            fetchedMeta[m].maxOutputTokens
                                                                              ? ` · 输出 ${formatTokenShort(fetchedMeta[m].maxOutputTokens)}`
                                                                              : ""
                                                                          }`}
                                                                        >
                                                                          同步接口元数据
                                                                        </button>
                                                                      )}
                                                                    {(limDraft.contextWindow ||
                                                                      limDraft.maxOutputTokens) && (
                                                                      <button
                                                                        type="button"
                                                                        onClick={() =>
                                                                          updateModelLimits(
                                                                            prov.uid,
                                                                            m,
                                                                            {
                                                                              contextWindow: "",
                                                                              maxOutputTokens: "",
                                                                            },
                                                                          )
                                                                        }
                                                                        className="text-[10.5px] hover:opacity-80"
                                                                        style={{
                                                                          color: "var(--text-muted)",
                                                                        }}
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
                                              className="flex items-center gap-2 h-8 px-2.5 rounded-lg border"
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
                                                    ? `搜索 ${fetched.length} 个已拉取模型，或回车手动添加`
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
                                                  transition={{ duration: 0.18 }}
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
                                                        const meta = fetchedMeta[m];
                                                        const tooltipParts = [meta?.name || m];
                                                        if (meta?.contextWindow) {
                                                          tooltipParts.push(
                                                            `上下文 ${formatTokenShort(meta.contextWindow)}`,
                                                          );
                                                        }
                                                        if (meta?.maxOutputTokens) {
                                                          tooltipParts.push(
                                                            `输出 ${formatTokenShort(meta.maxOutputTokens)}`,
                                                          );
                                                        }
                                                        return (
                                                          <motion.button
                                                            key={m}
                                                            type="button"
                                                            whileTap={{ scale: 0.95 }}
                                                            onClick={() =>
                                                              toggleModelEnabled(prov.uid, m)
                                                            }
                                                            title={tooltipParts.join(" · ")}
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
                                                            {meta?.contextWindow && (
                                                              <span className="text-[9.5px] opacity-75 ml-0.5">
                                                                {formatTokenShort(
                                                                  meta.contextWindow,
                                                                )}
                                                              </span>
                                                            )}
                                                          </motion.button>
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
                      </>
                    ) : (
                      <div
                        className="px-4 py-8 rounded-xl border text-[12.5px] text-center space-y-2"
                        style={{
                          borderColor: "var(--border-hairline)",
                          color: "var(--text-muted)",
                        }}
                      >
                        <div>尚未连接到运行中的 ai-harness serve 后端</div>
                        <button
                          type="button"
                          onClick={() => setActiveTab("runtime")}
                          className="h-7 px-3 rounded-lg border text-[12px] font-medium"
                          style={{
                            borderColor: "var(--border-strong)",
                            color: "var(--text-primary)",
                          }}
                        >
                          前往「运行与连接」配置地址
                        </button>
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
                    transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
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
                        <motion.button
                          type="button"
                          whileTap={{ scale: 0.97 }}
                          onClick={() => void handleReconnect()}
                          disabled={saving}
                          className="h-9 px-3 rounded-xl border text-[12px] font-medium flex items-center gap-1.5 shrink-0"
                          style={{ borderColor: "var(--border-strong)" }}
                        >
                          <RefreshCw className="w-3.5 h-3.5" />
                          同步
                        </motion.button>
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
                          className="pt-3 border-t space-y-3"
                          style={{ borderColor: "var(--border-hairline)" }}
                        >
                          <div
                            className="text-[11.5px] font-medium"
                            style={{ color: "var(--text-muted)" }}
                          >
                            黑板调度器 (Blackboard Orchestrator)
                          </div>

                          <div
                            className="flex items-center justify-between gap-3 px-3.5 py-2.5 rounded-xl border"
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
                            <ToggleSwitch
                              checked={dispatcher.bootstrapEnabled}
                              onChange={(checked) =>
                                setDispatcher({
                                  ...dispatcher,
                                  bootstrapEnabled: checked,
                                })
                              }
                              ariaLabel="启用首轮 Bootstrap 直探"
                            />
                          </div>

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
                                className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12px] font-mono"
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
                                className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12px] font-mono"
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
                                className="w-full h-9 px-2.5 rounded-xl border bg-transparent outline-none text-[12px] font-mono"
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
                    transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
                    className="space-y-3"
                  >
                    {runtimeConfig ? (
                      <>
                        <div className="space-y-1.5">
                          {runtimeConfig.plugins.map((p, idx) => {
                            const on = pluginToggles[p.id] ?? p.enabled;
                            return (
                              <motion.div
                                key={p.id}
                                initial={{ opacity: 0, y: 5 }}
                                animate={{ opacity: 1, y: 0 }}
                                transition={{ delay: idx * 0.02, duration: 0.16 }}
                                className="flex items-center justify-between px-3.5 py-2.5 rounded-xl border transition-colors"
                                style={{
                                  borderColor: "var(--border-hairline)",
                                  background: on ? "var(--bg-subtle)" : "transparent",
                                }}
                              >
                                <span className="text-[12.5px] font-mono">{p.id}</span>
                                <ToggleSwitch
                                  checked={on}
                                  onChange={(checked) =>
                                    setPluginToggles((prev) => ({
                                      ...prev,
                                      [p.id]: checked,
                                    }))
                                  }
                                  ariaLabel={`切换插件 ${p.id}`}
                                />
                              </motion.div>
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
                        className="px-3 py-8 rounded-xl border text-[12.5px] text-center"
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
                    transition={{ duration: 0.15, ease: [0.22, 1, 0.36, 1] }}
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
                              transition={{ delay: idx * 0.025, duration: 0.18 }}
                              className="flex items-center justify-between gap-3 px-3.5 py-2.5 rounded-xl border"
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
                        className="px-3 py-8 rounded-xl border text-[12.5px] text-center"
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

            {/* Footer Bar */}
            <div
              className="shrink-0 px-5 py-3 border-t flex items-center justify-between gap-2"
              style={{
                borderColor: "var(--border-hairline)",
                background: "var(--bg-canvas)",
              }}
            >
              <span className="text-[11px] hidden sm:inline" style={{ color: "var(--text-muted)" }}>
                密钥独立只写存入本地 0600 凭据库
              </span>
              <div className="flex items-center gap-2 ml-auto">
                <Dialog.Close
                  className="h-8 px-3.5 rounded-lg border text-[12.5px] transition-colors hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  取消
                </Dialog.Close>
                <motion.button
                  type="button"
                  whileTap={{ scale: 0.97 }}
                  disabled={saving || !connected || !runtimeConfig}
                  onClick={() => void handleHotReconcile()}
                  className="h-8 px-4 rounded-lg text-[12.5px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
                  style={{
                    background: "var(--accent-solid)",
                    color: "var(--accent-solid-text)",
                  }}
                >
                  {saving ? "应用中…" : "应用"}
                </motion.button>
              </div>
            </div>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
