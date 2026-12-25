import { useMemo, useState } from "react";
import { Popover } from "@base-ui/react/popover";
import { motion } from "motion/react";
import { Check, ChevronDown, Cpu, Image as ImageIcon, Loader2, Search } from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { ModelAvatar } from "./ModelAvatar";

interface ModelSelectorProps {
  compact?: boolean;
  variant?: "pill" | "ghost";
  align?: "start" | "end";
}

export function ModelSelector({
  compact = false,
  variant = "pill",
  align = "start",
}: ModelSelectorProps) {
  const { connected, runtimeConfig, switchActiveModel } = useWorkbenchStore();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [switching, setSwitching] = useState(false);

  const providers = runtimeConfig?.providers ?? [];
  const activeProvider = runtimeConfig?.defaultProvider ?? "";
  const activeModel = runtimeConfig?.activeModel ?? "";

  const activeProviderEntry = useMemo(
    () => providers.find((p) => p.name === activeProvider),
    [providers, activeProvider],
  );
  const activeSupportsVision = Boolean(
    activeModel && activeProviderEntry?.modelModalities?.[activeModel]?.includes("image"),
  );

  const groups = useMemo(() => {
    const q = query.trim().toLowerCase();
    return providers
      .map((p) => {
        const list = p.models.length > 0 ? p.models : p.defaultModel ? [p.defaultModel] : [];
        const filtered = q
          ? list.filter(
              (m) => m.toLowerCase().includes(q) || p.name.toLowerCase().includes(q),
            )
          : list;
        return { provider: p, models: filtered };
      })
      .filter((g) => g.models.length > 0);
  }, [providers, query]);

  const totalModels = useMemo(
    () =>
      providers.reduce(
        (acc, p) => acc + (p.models.length > 0 ? p.models : p.defaultModel ? [p.defaultModel] : []).length,
        0,
      ),
    [providers],
  );

  const handlePick = async (providerName: string, model: string) => {
    if (providerName === activeProvider && model === activeModel) {
      setOpen(false);
      return;
    }
    setSwitching(true);
    await switchActiveModel(providerName, model);
    setSwitching(false);
    setOpen(false);
    setQuery("");
  };

  const label = !connected
    ? "未连接"
    : activeModel
      ? compact || variant === "ghost"
        ? activeModel
        : `${activeProvider} / ${activeModel}`
      : activeProvider || "未配置模型";

  const isGhost = variant === "ghost";

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger
        disabled={!connected || totalModels === 0}
        className={
          isGhost
            ? "inline-flex items-center gap-1.5 px-2 h-8 rounded-lg text-[12px] font-mono transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50 max-w-[220px]"
            : "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[12px] font-mono border transition-colors hover:opacity-90 disabled:opacity-50 max-w-[260px]"
        }
        style={
          isGhost
            ? { color: "var(--text-secondary)" }
            : {
                background: "var(--bg-subtle)",
                borderColor: "var(--border-hairline)",
                color: "var(--text-secondary)",
              }
        }
        title={
          activeProvider && activeModel
            ? `${activeProvider} / ${activeModel}${activeSupportsVision ? " · 支持图像输入" : " · 仅文本"}`
            : label
        }
      >
        {switching ? (
          <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" />
        ) : activeModel ? (
          <ModelAvatar model={activeModel} size="sm" />
        ) : !isGhost ? (
          <Cpu className="w-3.5 h-3.5 shrink-0" />
        ) : null}
        <span className="truncate">{label}</span>
        {connected && activeSupportsVision && (
          isGhost ? (
            <span
              className="w-1.5 h-1.5 rounded-full shrink-0"
              style={{ background: "var(--status-run)" }}
              title="支持图像输入"
            />
          ) : (
            <span
              className="inline-flex items-center shrink-0"
              style={{ color: "var(--status-run)" }}
              title="支持图像输入"
            >
              <ImageIcon className="w-3 h-3" />
            </span>
          )
        )}
        {connected && totalModels > 0 && (
          <ChevronDown className="w-3 h-3 shrink-0 opacity-65" />
        )}
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Positioner side="top" align={align} sideOffset={8} className="z-50">
          <Popover.Popup className="outline-none">
            <motion.div
              initial={{ opacity: 0, y: 6, scale: 0.97 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ type: "spring", stiffness: 460, damping: 32 }}
              className="popover-surface w-[310px] max-w-[88vw] rounded-xl p-2 space-y-2"
            >
              <div
                className="flex items-center gap-2 px-2.5 h-8 rounded-lg border"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-canvas)",
                }}
              >
                <Search className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                <input
                  type="text"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="搜索已启用的模型…"
                  autoFocus
                  className="w-full bg-transparent outline-none text-[12px]"
                />
              </div>

              <div className="max-h-[260px] overflow-y-auto thin-scroll space-y-2 pr-0.5">
                {groups.map(({ provider, models }) => (
                  <div key={provider.name} className="space-y-0.5">
                    <div
                      className="px-2 py-0.5 text-[10.5px] font-mono font-medium flex items-center justify-between"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <span>{provider.name}</span>
                      <span>{models.length}</span>
                    </div>
                    {models.map((m) => {
                      const selected = provider.name === activeProvider && m === activeModel;
                      const hasVision = Boolean(provider.modelModalities?.[m]?.includes("image"));
                      return (
                        <button
                          key={`${provider.name}:${m}`}
                          type="button"
                          onClick={() => void handlePick(provider.name, m)}
                          className="w-full px-2.5 py-1.5 rounded-lg text-left text-[12px] font-mono flex items-center justify-between gap-2 transition-colors"
                          style={{
                            background: selected ? "var(--bg-subtle)" : "transparent",
                            color: selected ? "var(--text-primary)" : "var(--text-secondary)",
                          }}
                        >
                          <span className="flex items-center gap-2 min-w-0">
                            <ModelAvatar model={m} size="sm" />
                            <span className="truncate">{m}</span>
                          </span>
                          <span className="inline-flex items-center gap-1.5 shrink-0">
                            {hasVision && (
                              <span
                                className="inline-flex items-center gap-0.5 px-1 py-0.5 rounded text-[10px]"
                                style={{
                                  background: "var(--bg-surface)",
                                  color: "var(--status-run)",
                                }}
                                title="支持图像输入"
                              >
                                <ImageIcon className="w-2.5 h-2.5" />
                              </span>
                            )}
                            {selected && (
                              <Check
                                className="w-3.5 h-3.5 shrink-0"
                                style={{ color: "var(--status-run)" }}
                              />
                            )}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                ))}

                {groups.length === 0 && (
                  <div
                    className="py-5 text-center text-[12px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    没有匹配的已启用模型，可在左下角「运行期设置」勾选
                  </div>
                )}
              </div>
            </motion.div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
