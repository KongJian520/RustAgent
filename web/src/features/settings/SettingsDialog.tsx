import { useState, type FormEvent } from "react";
import {
  describeCredential,
  setCredential,
  unsetCredential,
} from "../../api/credentials";
import {
  createProvider,
  deleteProvider,
  discoverModels,
  updateProvider,
} from "../../api/providers";
import type {
  CredentialInfo,
  ModelDescriptor,
  ProviderResponse,
} from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import type { Messages } from "../../i18n";

interface SettingsDialogProps {
  open: boolean;
  providers: ProviderResponse[];
  t: Messages;
  onClose: () => void;
  onProvidersChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

const EMPTY_MODEL: ModelDescriptor = {
  id: "",
  name: "",
  enabled: true,
  context_window: null,
  max_output_tokens: null,
  input_modalities: null,
};

function looksLikeApiKey(value: string): boolean {
  const trimmed = value.trim();
  return trimmed.startsWith("sk-") || trimmed.length > 32;
}

export function SettingsDialog({
  open,
  providers,
  t,
  onClose,
  onProvidersChanged,
  onToast,
}: SettingsDialogProps) {
  const [tab, setTab] = useState<"providers" | "credentials">("providers");

  // Provider form state
  const [editingId, setEditingId] = useState<string | null>(null);
  const [providerId, setProviderId] = useState("");
  const [providerName, setProviderName] = useState("");
  const [protocol, setProtocol] = useState("openai_responses");
  const [baseUrl, setBaseUrl] = useState("https://api.openai.com/v1/");
  const [credentialId, setCredentialId] = useState("");
  const [inlineApiKey, setInlineApiKey] = useState("");
  const [defaultModel, setDefaultModel] = useState("");
  const [models, setModels] = useState<ModelDescriptor[]>([{ ...EMPTY_MODEL }]);
  const [savingProvider, setSavingProvider] = useState(false);
  const [discovering, setDiscovering] = useState(false);

  // Credential form state
  const [credId, setCredId] = useState("");
  const [credValue, setCredValue] = useState("");
  const [credInfo, setCredInfo] = useState<CredentialInfo | null>(null);
  const [busyCred, setBusyCred] = useState(false);

  if (!open) return null;

  const protocolOptions = [
    { value: "openai_responses", label: t.protocolResponses },
    { value: "openai_chat", label: t.protocolChatShelved },
    { value: "anthropic_messages", label: t.protocolAnthropicShelved },
    { value: "gemini_generate_content", label: t.protocolGeminiShelved },
  ];

  const resetProviderForm = () => {
    setEditingId(null);
    setProviderId("");
    setProviderName("");
    setProtocol("openai_responses");
    setBaseUrl("https://api.openai.com/v1/");
    setCredentialId("");
    setInlineApiKey("");
    setDefaultModel("");
    setModels([{ ...EMPTY_MODEL }]);
  };

  const startEdit = (provider: ProviderResponse) => {
    setEditingId(provider.id);
    setProviderId(provider.id);
    setProviderName(provider.name);
    setProtocol(provider.protocol);
    setBaseUrl(provider.base_url);
    setCredentialId(provider.credential_id ?? "");
    setInlineApiKey("");
    setDefaultModel(provider.default_model ?? "");
    setModels(
      provider.models.length > 0
        ? provider.models.map((m) => ({ ...m }))
        : [{ ...EMPTY_MODEL }],
    );
  };

  const handleSaveProvider = async (event: FormEvent) => {
    event.preventDefault();

    const trimmedProviderId = (editingId ?? providerId).trim();
    let resolvedCredId = credentialId.trim();
    const trimmedApiKey = inlineApiKey.trim();

    if (looksLikeApiKey(resolvedCredId) && !trimmedApiKey) {
      onToast("error", t.apiKeyInCredIdHint);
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
      onToast("error", t.needOneModel);
      return;
    }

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
        default_model: defaultModel.trim() || normalizedModels[0].id,
        models: normalizedModels,
      };

      if (editingId) {
        await updateProvider(editingId, payload);
        onToast("success", t.providerUpdated(editingId));
      } else {
        await createProvider({ id: trimmedProviderId, ...payload });
        onToast("success", t.providerCreated(trimmedProviderId));
      }
      await onProvidersChanged();
      resetProviderForm();
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSavingProvider(false);
    }
  };

  const handleDiscoverModels = async () => {
    const trimmedUrl = baseUrl.trim();
    if (!trimmedUrl) {
      onToast("error", t.needBaseUrl);
      return;
    }
    const trimmedCredId = credentialId.trim();
    const trimmedApiKey = inlineApiKey.trim();

    if (looksLikeApiKey(trimmedCredId) && !trimmedApiKey) {
      onToast("error", t.apiKeyInCredIdHint);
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
        onToast("info", t.noModelsReturned);
        return;
      }
      setModels((prev) => {
        const nonEmpty = prev.filter((m) => m.id.trim().length > 0);
        const existingIds = new Set(nonEmpty.map((m) => m.id.trim()));
        const additions: ModelDescriptor[] = result.models
          .filter((id) => !existingIds.has(id))
          .map((id) => ({
            id,
            name: id,
            enabled: true,
            context_window: null,
            max_output_tokens: null,
            input_modalities: null,
          }));
        return [...nonEmpty, ...additions];
      });
      if (!defaultModel.trim() && result.models[0]) {
        setDefaultModel(result.models[0]);
      }
      onToast("success", t.discoveredCount(result.models.length));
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
      if (editingId === id) resetProviderForm();
      onToast("success", t.providerDeleted(id));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const handleCheckCredential = async (idOverride?: string) => {
    const id = (idOverride ?? credId).trim();
    if (!id) return;
    setBusyCred(true);
    try {
      setCredId(id);
      const info = await describeCredential(id);
      setCredInfo(info);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyCred(false);
    }
  };

  const handleSaveCredential = async (event: FormEvent) => {
    event.preventDefault();
    const id = credId.trim();
    if (!id || !credValue) return;
    setBusyCred(true);
    try {
      const info = await setCredential(id, { value: credValue });
      setCredValue("");
      setCredInfo(info);
      onToast("success", t.credentialSaved(id));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyCred(false);
    }
  };

  const handleUnsetCredential = async () => {
    const id = credId.trim();
    if (!id) return;
    setBusyCred(true);
    try {
      await unsetCredential(id);
      const info = await describeCredential(id);
      setCredInfo(info);
      onToast("success", t.credentialRemoved(id));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyCred(false);
    }
  };

  const referencedCredIds = Array.from(
    new Set(
      providers
        .map((p) => p.credential_id)
        .filter((v): v is string => Boolean(v)),
    ),
  );

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-4 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t.settings}
        onClick={(e) => e.stopPropagation()}
        className="app-canvas flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl"
      >
        <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-5 py-3.5">
          <div className="flex items-center gap-4">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t.settings}
            </h2>
            <div className="flex gap-1 rounded-lg bg-[var(--bg-subtle)] p-0.5">
              <button
                type="button"
                onClick={() => setTab("providers")}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  tab === "providers"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-sm"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t.providersTab}
              </button>
              <button
                type="button"
                onClick={() => setTab("credentials")}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  tab === "credentials"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-sm"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t.credentialsTab}
              </button>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t.close}
          </button>
        </div>

        <div className="thin-scroll flex-1 overflow-y-auto p-5">
          {tab === "providers" ? (
            <div className="space-y-5">
              <div className="space-y-2">
                <div className="text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
                  {t.configuredProviders}
                </div>
                {providers.length === 0 ? (
                  <div className="rounded-xl border border-dashed border-[var(--border-strong)] px-4 py-3 text-xs text-[var(--text-muted)]">
                    {t.noProvidersConfigured}
                  </div>
                ) : (
                  <div className="space-y-2">
                    {providers.map((provider) => (
                      <div
                        key={provider.id}
                        className="surface-card flex items-center justify-between gap-3 rounded-xl px-3.5 py-2.5"
                      >
                        <div className="min-w-0">
                          <div className="flex items-center gap-2">
                            <span className="text-xs font-semibold text-[var(--text-primary)]">
                              {provider.name}
                            </span>
                            <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]">
                              {provider.protocol}
                            </span>
                          </div>
                          <div className="mt-0.5 truncate text-[11px] text-[var(--text-muted)]">
                            {provider.id} · {provider.base_url}
                            {provider.credential_id
                              ? ` · key: ${provider.credential_id}`
                              : ""}
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => startEdit(provider)}
                            className="rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                          >
                            {t.edit}
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleDeleteProvider(provider.id)}
                            className="rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-red-600 hover:bg-red-500/10 dark:text-red-400"
                          >
                            {t.delete}
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              <form
                onSubmit={(e) => void handleSaveProvider(e)}
                className="surface-card space-y-3 rounded-xl p-4"
              >
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-[var(--text-primary)]">
                    {editingId ? t.editProvider(editingId) : t.addProvider}
                  </span>
                  {editingId && (
                    <button
                      type="button"
                      onClick={resetProviderForm}
                      className="text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    >
                      {t.cancelEdit}
                    </button>
                  )}
                </div>

                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>{t.providerId}</span>
                    <input
                      value={providerId}
                      onChange={(e) => setProviderId(e.target.value)}
                      disabled={editingId !== null}
                      placeholder="openai"
                      required
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)] disabled:opacity-60"
                    />
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>{t.displayName}</span>
                    <input
                      value={providerName}
                      onChange={(e) => setProviderName(e.target.value)}
                      placeholder="OpenAI"
                      required
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>{t.protocol}</span>
                    <select
                      value={protocol}
                      onChange={(e) => setProtocol(e.target.value)}
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                    >
                      {protocolOptions.map((item) => (
                        <option key={item.value} value={item.value}>
                          {item.label}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>{t.credentialId}</span>
                    <input
                      value={credentialId}
                      onChange={(e) => setCredentialId(e.target.value)}
                      placeholder="openai-key"
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                    <span className="block text-[10px] text-[var(--text-muted)]">
                      {t.credentialIdHint}
                    </span>
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)] sm:col-span-2">
                    <span>{t.apiKeyLabel}</span>
                    <input
                      type="password"
                      autoComplete="off"
                      value={inlineApiKey}
                      onChange={(e) => setInlineApiKey(e.target.value)}
                      placeholder={t.apiKeyPlaceholder}
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)] sm:col-span-2">
                    <span>{t.baseUrl}</span>
                    <input
                      value={baseUrl}
                      onChange={(e) => setBaseUrl(e.target.value)}
                      placeholder="https://api.openai.com/v1/"
                      required
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                </div>

                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="text-[11px] text-[var(--text-secondary)]">
                      {t.models}
                    </span>
                    <div className="flex items-center gap-3">
                      <button
                        type="button"
                        disabled={discovering || !baseUrl.trim()}
                        onClick={() => void handleDiscoverModels()}
                        className="text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:underline disabled:opacity-40"
                      >
                        {discovering ? t.discovering : t.autoDiscover}
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setModels((prev) => [...prev, { ...EMPTY_MODEL }])
                        }
                        className="text-[11px] text-[var(--accent-warm)] hover:underline"
                      >
                        {t.addModel}
                      </button>
                    </div>
                  </div>
                  {models.map((model, index) => (
                    <div key={index} className="flex items-center gap-2">
                      <input
                        value={model.id}
                        onChange={(e) =>
                          setModels((prev) =>
                            prev.map((m, i) =>
                              i === index ? { ...m, id: e.target.value } : m,
                            ),
                          )
                        }
                        placeholder={t.modelIdPlaceholder}
                        className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                      />
                      <input
                        value={model.name}
                        onChange={(e) =>
                          setModels((prev) =>
                            prev.map((m, i) =>
                              i === index ? { ...m, name: e.target.value } : m,
                            ),
                          )
                        }
                        placeholder={t.modelNamePlaceholder}
                        className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                      />
                      <label className="flex items-center gap-1 text-[11px] text-[var(--text-muted)]">
                        <input
                          type="checkbox"
                          checked={model.enabled}
                          onChange={(e) =>
                            setModels((prev) =>
                              prev.map((m, i) =>
                                i === index
                                  ? { ...m, enabled: e.target.checked }
                                  : m,
                              ),
                            )
                          }
                        />
                        {t.enabled}
                      </label>
                      {models.length > 1 && (
                        <button
                          type="button"
                          onClick={() =>
                            setModels((prev) =>
                              prev.filter((_, i) => i !== index),
                            )
                          }
                          className="rounded px-1.5 py-1 text-xs text-[var(--text-muted)] hover:text-red-500"
                        >
                          ×
                        </button>
                      )}
                    </div>
                  ))}
                </div>

                <label className="block space-y-1 text-[11px] text-[var(--text-secondary)]">
                  <span>{t.defaultModelOptional}</span>
                  <input
                    value={defaultModel}
                    onChange={(e) => setDefaultModel(e.target.value)}
                    placeholder={t.defaultModelPlaceholder}
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                  />
                </label>

                <button
                  type="submit"
                  disabled={savingProvider}
                  className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-medium text-[var(--accent-solid-text)] transition-opacity disabled:opacity-40"
                >
                  {savingProvider
                    ? t.saving
                    : editingId
                      ? t.saveChanges
                      : t.createProvider}
                </button>
              </form>
            </div>
          ) : (
            <div className="space-y-4">
              {referencedCredIds.length > 0 && (
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
                    {t.referencedByProviders}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {referencedCredIds.map((id) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => void handleCheckCredential(id)}
                        className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2.5 py-1 font-mono text-[11px] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                      >
                        {id}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              <form
                onSubmit={(e) => void handleSaveCredential(e)}
                className="surface-card space-y-3 rounded-xl p-4"
              >
                <div className="flex items-end gap-2">
                  <label className="flex-1 space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>{t.credentialId}</span>
                    <input
                      value={credId}
                      onChange={(e) => setCredId(e.target.value)}
                      placeholder="openai-key"
                      required
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                  <button
                    type="button"
                    disabled={busyCred || !credId.trim()}
                    onClick={() => void handleCheckCredential()}
                    className="rounded-lg border border-[var(--border-strong)] px-3 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  >
                    {t.check}
                  </button>
                </div>

                {credInfo && (
                  <div className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]">
                    <strong>
                      {credInfo.configured ? t.configured : t.notConfigured}
                    </strong>
                    {credInfo.masked ? ` · ${credInfo.masked}` : ""}
                    {credInfo.source ? ` · ${credInfo.source}` : ""}
                  </div>
                )}

                <label className="block space-y-1 text-[11px] text-[var(--text-secondary)]">
                  <span>{t.apiKeyLabel}</span>
                  <input
                    type="password"
                    value={credValue}
                    onChange={(e) => setCredValue(e.target.value)}
                    placeholder={t.apiKeyPlaceholder}
                    autoComplete="off"
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                  />
                </label>

                <div className="flex items-center gap-2">
                  <button
                    type="submit"
                    disabled={busyCred || !credId.trim() || !credValue}
                    className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-medium text-[var(--accent-solid-text)] transition-opacity disabled:opacity-40"
                  >
                    {t.saveSecret}
                  </button>
                  <button
                    type="button"
                    disabled={busyCred || !credId.trim()}
                    onClick={() => void handleUnsetCredential()}
                    className="rounded-lg border border-red-500/30 px-3 py-1.5 text-xs text-red-600 hover:bg-red-500/10 disabled:opacity-40 dark:text-red-400"
                  >
                    {t.remove}
                  </button>
                </div>
              </form>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
