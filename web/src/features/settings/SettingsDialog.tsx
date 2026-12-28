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

interface SettingsDialogProps {
  open: boolean;
  providers: ProviderResponse[];
  onClose: () => void;
  onProvidersChanged: () => Promise<void>;
}

const PROTOCOLS = [
  { value: "openai_responses", label: "OpenAI Responses (Supported)" },
  { value: "openai_chat", label: "OpenAI Chat (Shelved)" },
  { value: "anthropic_messages", label: "Anthropic Messages (Shelved)" },
  { value: "gemini_generate_content", label: "Gemini GenerateContent (Shelved)" },
];

const EMPTY_MODEL: ModelDescriptor = {
  id: "",
  name: "",
  enabled: true,
  context_window: null,
  max_output_tokens: null,
  input_modalities: null,
};

export function SettingsDialog({
  open,
  providers,
  onClose,
  onProvidersChanged,
}: SettingsDialogProps) {
  const [tab, setTab] = useState<"providers" | "credentials">("providers");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  // Provider form state
  const [editingId, setEditingId] = useState<string | null>(null);
  const [providerId, setProviderId] = useState("");
  const [providerName, setProviderName] = useState("");
  const [protocol, setProtocol] = useState("openai_responses");
  const [baseUrl, setBaseUrl] = useState("https://api.openai.com/v1/");
  const [credentialId, setCredentialId] = useState("");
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

  const resetProviderForm = () => {
    setEditingId(null);
    setProviderId("");
    setProviderName("");
    setProtocol("openai_responses");
    setBaseUrl("https://api.openai.com/v1/");
    setCredentialId("");
    setDefaultModel("");
    setModels([{ ...EMPTY_MODEL }]);
  };

  const startEdit = (provider: ProviderResponse) => {
    setError(null);
    setNotice(null);
    setEditingId(provider.id);
    setProviderId(provider.id);
    setProviderName(provider.name);
    setProtocol(provider.protocol);
    setBaseUrl(provider.base_url);
    setCredentialId(provider.credential_id ?? "");
    setDefaultModel(provider.default_model ?? "");
    setModels(
      provider.models.length > 0
        ? provider.models.map((m) => ({ ...m }))
        : [{ ...EMPTY_MODEL }],
    );
  };

  const handleSaveProvider = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setNotice(null);

    const normalizedModels = models
      .map((m) => ({
        ...m,
        id: m.id.trim(),
        name: (m.name || m.id).trim(),
      }))
      .filter((m) => m.id.length > 0);

    if (normalizedModels.length === 0) {
      setError("Please add at least one model.");
      return;
    }

    const payload = {
      name: providerName.trim(),
      protocol,
      base_url: baseUrl.trim(),
      credential_id: credentialId.trim() || null,
      default_model: defaultModel.trim() || normalizedModels[0].id,
      models: normalizedModels,
    };

    setSavingProvider(true);
    try {
      if (editingId) {
        await updateProvider(editingId, payload);
        setNotice(`Updated provider "${editingId}".`);
      } else {
        await createProvider({ id: providerId.trim(), ...payload });
        setNotice(`Created provider "${providerId.trim()}".`);
      }
      await onProvidersChanged();
      resetProviderForm();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingProvider(false);
    }
  };

  const handleDiscoverModels = async () => {
    const trimmedUrl = baseUrl.trim();
    if (!trimmedUrl) {
      setError("Please enter a Base URL before discovering models.");
      return;
    }
    setError(null);
    setNotice(null);
    setDiscovering(true);
    try {
      const result = await discoverModels({
        protocol,
        base_url: trimmedUrl,
        credential_id: credentialId.trim() || null,
      });
      if (result.models.length === 0) {
        setNotice("No models returned by upstream endpoint.");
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
      setNotice(`Discovered ${result.models.length} models.`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleDeleteProvider = async (id: string) => {
    setError(null);
    setNotice(null);
    try {
      await deleteProvider(id);
      await onProvidersChanged();
      if (editingId === id) resetProviderForm();
      setNotice(`Deleted provider "${id}".`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCheckCredential = async (idOverride?: string) => {
    const id = (idOverride ?? credId).trim();
    if (!id) return;
    setError(null);
    setNotice(null);
    setBusyCred(true);
    try {
      setCredId(id);
      const info = await describeCredential(id);
      setCredInfo(info);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyCred(false);
    }
  };

  const handleSaveCredential = async (event: FormEvent) => {
    event.preventDefault();
    const id = credId.trim();
    if (!id || !credValue) return;
    setError(null);
    setNotice(null);
    setBusyCred(true);
    try {
      const info = await setCredential(id, { value: credValue });
      setCredValue("");
      setCredInfo(info);
      setNotice(`Saved credential "${id}".`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyCred(false);
    }
  };

  const handleUnsetCredential = async () => {
    const id = credId.trim();
    if (!id) return;
    setError(null);
    setNotice(null);
    setBusyCred(true);
    try {
      await unsetCredential(id);
      const info = await describeCredential(id);
      setCredInfo(info);
      setNotice(`Removed credential "${id}".`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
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
        aria-label="Settings"
        onClick={(e) => e.stopPropagation()}
        className="app-canvas flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl"
      >
        <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-5 py-3.5">
          <div className="flex items-center gap-4">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              Settings
            </h2>
            <div className="flex gap-1 rounded-lg bg-[var(--bg-subtle)] p-0.5">
              <button
                type="button"
                onClick={() => {
                  setTab("providers");
                  setError(null);
                  setNotice(null);
                }}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  tab === "providers"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-sm"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                Providers
              </button>
              <button
                type="button"
                onClick={() => {
                  setTab("credentials");
                  setError(null);
                  setNotice(null);
                }}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  tab === "credentials"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-sm"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                Credentials
              </button>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            Close
          </button>
        </div>

        {(error || notice) && (
          <div
            className={`border-b px-5 py-2 text-xs ${
              error
                ? "border-red-500/20 bg-red-500/10 text-red-700 dark:text-red-300"
                : "border-emerald-500/20 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
            }`}
          >
            {error ?? notice}
          </div>
        )}

        <div className="thin-scroll flex-1 overflow-y-auto p-5">
          {tab === "providers" ? (
            <div className="space-y-5">
              <div className="space-y-2">
                <div className="text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
                  Configured Providers
                </div>
                {providers.length === 0 ? (
                  <div className="rounded-xl border border-dashed border-[var(--border-strong)] px-4 py-3 text-xs text-[var(--text-muted)]">
                    No providers configured yet. Add one below using{" "}
                    <span className="font-mono">openai_responses</span>.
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
                            Edit
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleDeleteProvider(provider.id)}
                            className="rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-red-600 hover:bg-red-500/10 dark:text-red-400"
                          >
                            Delete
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
                    {editingId ? `Edit Provider: ${editingId}` : "Add Provider"}
                  </span>
                  {editingId && (
                    <button
                      type="button"
                      onClick={resetProviderForm}
                      className="text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    >
                      Cancel Edit
                    </button>
                  )}
                </div>

                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>Provider ID</span>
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
                    <span>Display Name</span>
                    <input
                      value={providerName}
                      onChange={(e) => setProviderName(e.target.value)}
                      placeholder="OpenAI"
                      required
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>Protocol</span>
                    <select
                      value={protocol}
                      onChange={(e) => setProtocol(e.target.value)}
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                    >
                      {PROTOCOLS.map((item) => (
                        <option key={item.value} value={item.value}>
                          {item.label}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)]">
                    <span>Credential ID</span>
                    <input
                      value={credentialId}
                      onChange={(e) => setCredentialId(e.target.value)}
                      placeholder="openai-key"
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-strong)]"
                    />
                  </label>
                  <label className="space-y-1 text-[11px] text-[var(--text-secondary)] sm:col-span-2">
                    <span>Base URL</span>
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
                      Models
                    </span>
                    <div className="flex items-center gap-3">
                      <button
                        type="button"
                        disabled={discovering || !baseUrl.trim()}
                        onClick={() => void handleDiscoverModels()}
                        className="text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:underline disabled:opacity-40"
                      >
                        {discovering ? "Discovering..." : "Auto Discover"}
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setModels((prev) => [...prev, { ...EMPTY_MODEL }])
                        }
                        className="text-[11px] text-[var(--accent-warm)] hover:underline"
                      >
                        + Add Model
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
                        placeholder="model id (e.g. gpt-4.1)"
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
                        placeholder="display name"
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
                        on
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
                  <span>Default Model ID (optional)</span>
                  <input
                    value={defaultModel}
                    onChange={(e) => setDefaultModel(e.target.value)}
                    placeholder="defaults to first model"
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none"
                  />
                </label>

                <button
                  type="submit"
                  disabled={savingProvider}
                  className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-medium text-[var(--accent-solid-text)] transition-opacity disabled:opacity-40"
                >
                  {savingProvider
                    ? "Saving..."
                    : editingId
                      ? "Save Changes"
                      : "Create Provider"}
                </button>
              </form>
            </div>
          ) : (
            <div className="space-y-4">
              {referencedCredIds.length > 0 && (
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
                    Referenced by Providers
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
                    <span>Credential ID</span>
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
                    Check
                  </button>
                </div>

                {credInfo && (
                  <div className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]">
                    Status:{" "}
                    <strong>
                      {credInfo.configured ? "Configured" : "Not configured"}
                    </strong>
                    {credInfo.masked ? ` · ${credInfo.masked}` : ""}
                    {credInfo.source ? ` · ${credInfo.source}` : ""}
                  </div>
                )}

                <label className="block space-y-1 text-[11px] text-[var(--text-secondary)]">
                  <span>API Key Value (write-only, never displayed)</span>
                  <input
                    type="password"
                    value={credValue}
                    onChange={(e) => setCredValue(e.target.value)}
                    placeholder="sk-..."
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
                    Save Secret
                  </button>
                  <button
                    type="button"
                    disabled={busyCred || !credId.trim()}
                    onClick={() => void handleUnsetCredential()}
                    className="rounded-lg border border-red-500/30 px-3 py-1.5 text-xs text-red-600 hover:bg-red-500/10 disabled:opacity-40 dark:text-red-400"
                  >
                    Remove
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
