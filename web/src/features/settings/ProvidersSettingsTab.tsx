import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Accordion } from "@base-ui/react/accordion";
import { Button } from "@base-ui/react/button";
import { AnimatePresence, motion } from "motion/react";
import { ChevronDown, Cpu, Plus, Trash2 } from "lucide-react";
import { deleteProvider } from "../../api/providers";
import type { ProviderResponse } from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import { ProviderForm } from "./ProviderForm";
import type { SettingsSectionDefinition } from "./settingsTypes";

interface ProvidersSettingsTabProps {
  providers: ProviderResponse[];
  onProvidersChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

export function ProvidersSettingsTab({
  providers,
  onProvidersChanged,
  onToast,
}: ProvidersSettingsTabProps) {
  const { t } = useTranslation();
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const openAddForm = () => {
    setConfirmDeleteId(null);
    if (formOpen && !editingId) {
      setFormOpen(false);
      return;
    }
    setEditingId(null);
    setFormOpen(true);
  };

  const closeForm = () => {
    setEditingId(null);
    setFormOpen(false);
  };

  const handleSaved = async () => {
    await onProvidersChanged();
    closeForm();
  };

  const handleDeleteProvider = async (id: string) => {
    try {
      await deleteProvider(id);
      setConfirmDeleteId(null);
      await onProvidersChanged();
      if (editingId === id) {
        closeForm();
      }
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="space-y-3">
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
              formOpen && !editingId ? "var(--bg-subtle)" : "var(--bg-surface)",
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
            <ProviderForm
              key="new"
              editingProvider={null}
              onSaved={handleSaved}
              onCancel={closeForm}
              onToast={onToast}
            />
          </motion.div>
        )}
      </AnimatePresence>

      <Accordion.Root
        value={formOpen && editingId ? [editingId] : []}
        onValueChange={(values) => {
          setConfirmDeleteId(null);
          const next = values[0];
          if (typeof next === "string") {
            setEditingId(next);
            setFormOpen(true);
          } else if (editingId) {
            closeForm();
          }
        }}
        className="space-y-2"
      >
        {providers.map((provider) => {
          const isOpen = editingId === provider.id && formOpen;
          const confirmingDelete = confirmDeleteId === provider.id;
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
                  {confirmingDelete ? (
                    <div className="flex shrink-0 items-center gap-1">
                      <Button
                        type="button"
                        onClick={() => void handleDeleteProvider(provider.id)}
                        className="h-7 rounded-md bg-red-600 px-2 text-[11.5px] font-medium text-white transition-opacity hover:opacity-90"
                      >
                        {t("delete")}
                      </Button>
                      <Button
                        type="button"
                        onClick={() => setConfirmDeleteId(null)}
                        className="h-7 rounded-md border px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)]"
                        style={{
                          borderColor: "var(--border-strong)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t("cancel")}
                      </Button>
                    </div>
                  ) : (
                    <Button
                      type="button"
                      onClick={() => setConfirmDeleteId(provider.id)}
                      aria-label={t("delete")}
                      className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center hover:text-red-500"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  )}
                </div>

                <Accordion.Panel className="h-[var(--accordion-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
                  <div
                    className="border-t p-3"
                    style={{
                      borderColor: "var(--border-hairline)",
                    }}
                  >
                    {isOpen && (
                      <ProviderForm
                        key={provider.id}
                        editingProvider={provider}
                        onSaved={handleSaved}
                        onCancel={closeForm}
                        onToast={onToast}
                      />
                    )}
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
    </div>
  );
}

export const providersSettingsSection: SettingsSectionDefinition = {
  id: "providers",
  labelKey: "providersTab",
  Icon: Cpu,
  panelClassName: "space-y-3",
  render: (ctx) => (
    <ProvidersSettingsTab
      providers={ctx.providers}
      onProvidersChanged={ctx.onProvidersChanged}
      onToast={ctx.onToast}
    />
  ),
};
