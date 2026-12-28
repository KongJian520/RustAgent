import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AnimatePresence, motion } from "motion/react";
import { Check, ChevronDown, Cpu, Image as ImageIcon, Search } from "lucide-react";
import type { ProviderResponse } from "../../api/types";

interface ModelSelectorProps {
  providers: ProviderResponse[];
  selectedProviderId: string;
  selectedModelId: string;
  onSelect: (providerId: string, modelId: string) => void;
  onOpenSettings: () => void;
}

export function ModelSelector({
  providers,
  selectedProviderId,
  selectedModelId,
  onSelect,
  onOpenSettings,
}: ModelSelectorProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setOpen(false);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  const activeProvider = useMemo(
    () => providers.find((p) => p.id === selectedProviderId),
    [providers, selectedProviderId],
  );
  const activeModel = useMemo(
    () => activeProvider?.models.find((m) => m.id === selectedModelId),
    [activeProvider, selectedModelId],
  );
  const activeSupportsVision = Boolean(
    activeModel?.input_modalities?.includes("image"),
  );

  const groups = useMemo(() => {
    const q = query.trim().toLowerCase();
    return providers
      .map((provider) => {
        const enabledModels = provider.models.filter((m) => m.enabled);
        const filtered = q
          ? enabledModels.filter(
              (m) =>
                m.id.toLowerCase().includes(q) ||
                m.name.toLowerCase().includes(q) ||
                provider.name.toLowerCase().includes(q),
            )
          : enabledModels;
        return { provider, models: filtered };
      })
      .filter((group) => group.models.length > 0);
  }, [providers, query]);

  const totalModels = useMemo(
    () =>
      providers.reduce(
        (acc, p) => acc + p.models.filter((m) => m.enabled).length,
        0,
      ),
    [providers],
  );

  const handlePick = (providerId: string, modelId: string) => {
    onSelect(providerId, modelId);
    setOpen(false);
    setQuery("");
  };

  if (totalModels === 0) {
    return (
      <button
        type="button"
        onClick={onOpenSettings}
        className="inline-flex h-8 max-w-[220px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)]"
        style={{ color: "var(--text-muted)" }}
      >
        <Cpu className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">{t("noModelConfigured")}</span>
      </button>
    );
  }

  return (
    <div ref={containerRef} className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex h-8 max-w-[220px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)]"
        style={{ color: "var(--text-secondary)" }}
        title={
          activeProvider && selectedModelId
            ? `${activeProvider.name} / ${selectedModelId}`
            : undefined
        }
      >
        <span className="truncate">{selectedModelId || t("noEnabledModels")}</span>
        {activeSupportsVision && (
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full"
            style={{ background: "var(--status-run)" }}
          />
        )}
        <ChevronDown className="h-3 w-3 shrink-0 opacity-65" />
      </button>

      <AnimatePresence>
        {open && (
          <motion.div
            initial={{ opacity: 0, y: 6, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 4, scale: 0.97 }}
            transition={{ type: "spring", stiffness: 460, damping: 32 }}
            className="popover-surface absolute bottom-full right-0 z-50 mb-2 w-[310px] max-w-[88vw] space-y-2 rounded-xl p-2"
          >
            <div
              className="flex h-8 items-center gap-2 rounded-lg border px-2.5"
              style={{
                borderColor: "var(--border-hairline)",
                background: "var(--bg-canvas)",
              }}
            >
              <Search
                className="h-3.5 w-3.5 shrink-0"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("searchModelsPlaceholder")}
                autoFocus
                className="w-full bg-transparent text-[12px] outline-none"
              />
            </div>

            <div className="thin-scroll max-h-[260px] space-y-2 overflow-y-auto pr-0.5">
              {groups.map(({ provider, models }) => (
                <div key={provider.id} className="space-y-0.5">
                  <div
                    className="flex items-center justify-between px-2 py-0.5 font-mono text-[10.5px] font-medium"
                    style={{ color: "var(--text-muted)" }}
                  >
                    <span>{provider.name}</span>
                    <span>{models.length}</span>
                  </div>
                  {models.map((m) => {
                    const selected =
                      provider.id === selectedProviderId &&
                      m.id === selectedModelId;
                    const hasVision = Boolean(
                      m.input_modalities?.includes("image"),
                    );
                    return (
                      <button
                        key={`${provider.id}:${m.id}`}
                        type="button"
                        onClick={() => handlePick(provider.id, m.id)}
                        className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)]"
                        style={{
                          background: selected
                            ? "var(--bg-subtle)"
                            : "transparent",
                          color: selected
                            ? "var(--text-primary)"
                            : "var(--text-secondary)",
                        }}
                      >
                        <span className="truncate">{m.id}</span>
                        <span className="inline-flex shrink-0 items-center gap-1.5">
                          {hasVision && (
                            <span
                              className="inline-flex items-center rounded px-1 py-0.5 text-[10px]"
                              style={{
                                background: "var(--bg-surface)",
                                color: "var(--status-run)",
                              }}
                            >
                              <ImageIcon className="h-2.5 w-2.5" />
                            </span>
                          )}
                          {selected && (
                            <Check
                              className="h-3.5 w-3.5 shrink-0"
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
                  {t("noEnabledModels")}
                </div>
              )}
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
