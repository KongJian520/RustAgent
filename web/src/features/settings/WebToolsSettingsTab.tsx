import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Globe } from "lucide-react";
import { describeCredential, setCredential } from "../../api/credentials";
import type {
  WebFetchBackend,
  WebSearchBackend,
  WebToolsConfig,
} from "../../api/types";
import { getWebTools, updateWebTools } from "../../api/webTools";
import { SelectField } from "../../components/ui/SelectField";
import type {
  SettingsSectionContext,
  SettingsSectionDefinition,
} from "./settingsTypes";

const DEFAULT_BASE_URL = "https://api.deepseek.com";
const DEFAULT_FETCH_CRED_ID = "web-fetch-deepseek";
const DEFAULT_SEARCH_CRED_ID = "web-search-deepseek";

const INPUT_CLASS =
  "h-8 w-full min-w-0 rounded-lg border px-2.5 text-[12px] outline-none";

const INPUT_STYLE = {
  backgroundColor: "var(--bg-canvas)",
  borderColor: "var(--border-strong)",
  color: "var(--text-primary)",
} as const;

type FetchMode = WebFetchBackend["type"];
type SearchMode = WebSearchBackend["type"];

function parsePositiveInt(raw: string, fallback: number): number {
  const parsed = Number.parseInt(raw.trim(), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

function WebToolsSettingsTab({
  open,
  isActive,
  onToast,
}: SettingsSectionContext) {
  const { t } = useTranslation();
  const [saving, setSaving] = useState(false);

  const [fetchMode, setFetchMode] = useState<FetchMode>("direct");
  const [fetchBaseUrl, setFetchBaseUrl] = useState(DEFAULT_BASE_URL);
  const [fetchCredId, setFetchCredId] = useState(DEFAULT_FETCH_CRED_ID);
  const [fetchHasKey, setFetchHasKey] = useState(false);
  const [fetchApiKey, setFetchApiKey] = useState("");

  const [searchMode, setSearchMode] = useState<SearchMode>("disabled");
  const [searchBaseUrl, setSearchBaseUrl] = useState(DEFAULT_BASE_URL);
  const [searchCredId, setSearchCredId] = useState(DEFAULT_SEARCH_CRED_ID);
  const [searchHasKey, setSearchHasKey] = useState(false);
  const [searchApiKey, setSearchApiKey] = useState("");

  const [timeoutMs, setTimeoutMs] = useState("20000");
  const [maxChars, setMaxChars] = useState("16000");

  const applyConfig = useCallback((cfg: WebToolsConfig) => {
    setFetchMode(cfg.fetch.type);
    const resolvedFetchCred =
      cfg.fetch.type === "deepseek_api" && cfg.fetch.credential_id
        ? cfg.fetch.credential_id
        : DEFAULT_FETCH_CRED_ID;
    setFetchCredId(resolvedFetchCred);
    if (cfg.fetch.type === "deepseek_api") {
      setFetchBaseUrl(cfg.fetch.base_url);
    }

    setSearchMode(cfg.search.type);
    const resolvedSearchCred =
      cfg.search.type === "deepseek_api" && cfg.search.credential_id
        ? cfg.search.credential_id
        : DEFAULT_SEARCH_CRED_ID;
    setSearchCredId(resolvedSearchCred);
    if (cfg.search.type === "deepseek_api") {
      setSearchBaseUrl(cfg.search.base_url);
    }

    setTimeoutMs(String(cfg.timeout_ms));
    setMaxChars(String(cfg.max_chars));
    return { resolvedFetchCred, resolvedSearchCred };
  }, []);

  const load = useCallback(async () => {
    try {
      const cfg = await getWebTools();
      const { resolvedFetchCred, resolvedSearchCred } = applyConfig(cfg);
      const [fetchCred, searchCred] = await Promise.all([
        describeCredential(resolvedFetchCred).catch(() => null),
        describeCredential(resolvedSearchCred).catch(() => null),
      ]);
      setFetchHasKey(Boolean(fetchCred?.configured));
      setSearchHasKey(Boolean(searchCred?.configured));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  }, [applyConfig, onToast]);

  useEffect(() => {
    if (!open || !isActive) return;
    void load();
  }, [open, isActive, load]);

  const handleSave = async () => {
    if (
      fetchMode === "deepseek_api" &&
      !fetchHasKey &&
      !fetchApiKey.trim()
    ) {
      onToast("error", t("webToolsApiKeyRequired"));
      return;
    }
    if (
      searchMode === "deepseek_api" &&
      !searchHasKey &&
      !searchApiKey.trim()
    ) {
      onToast("error", t("webToolsApiKeyRequired"));
      return;
    }

    setSaving(true);
    try {
      if (fetchMode === "deepseek_api" && fetchApiKey.trim()) {
        await setCredential(fetchCredId, { value: fetchApiKey.trim() });
        setFetchHasKey(true);
      }
      if (searchMode === "deepseek_api" && searchApiKey.trim()) {
        await setCredential(searchCredId, { value: searchApiKey.trim() });
        setSearchHasKey(true);
      }

      const fetch: WebFetchBackend =
        fetchMode === "deepseek_api"
          ? {
              type: "deepseek_api",
              base_url: fetchBaseUrl.trim() || DEFAULT_BASE_URL,
              credential_id: fetchCredId,
            }
          : { type: fetchMode };

      const search: WebSearchBackend =
        searchMode === "deepseek_api"
          ? {
              type: "deepseek_api",
              base_url: searchBaseUrl.trim() || DEFAULT_BASE_URL,
              credential_id: searchCredId,
            }
          : { type: "disabled" };

      const saved = await updateWebTools({
        fetch,
        search,
        timeout_ms: parsePositiveInt(timeoutMs, 20_000),
        max_chars: parsePositiveInt(maxChars, 16_000),
      });
      applyConfig(saved);
      setFetchApiKey("");
      setSearchApiKey("");
      onToast("success", t("webToolsSaved"));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="space-y-5">
      {/* web_fetch */}
      <section className="space-y-2.5">
        <span
          className="block text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("webToolsFetchTitle")}
        </span>
        <div
          className="space-y-2.5 rounded-xl border p-3.5"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-surface)",
          }}
        >
          <SelectField
            value={fetchMode}
            options={[
              { value: "direct", label: t("webToolsFetchDirect") },
              { value: "deepseek_api", label: t("webToolsBackendDeepseek") },
              { value: "disabled", label: t("webToolsDisabled") },
            ]}
            onValueChange={setFetchMode}
            className="w-full"
          />

          {fetchMode === "deepseek_api" && (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <input
                type="text"
                value={fetchBaseUrl}
                onChange={(e) => setFetchBaseUrl(e.target.value)}
                placeholder={DEFAULT_BASE_URL}
                className={`${INPUT_CLASS} font-mono`}
                style={INPUT_STYLE}
              />
              <input
                type="password"
                value={fetchApiKey}
                onChange={(e) => setFetchApiKey(e.target.value)}
                placeholder={
                  fetchHasKey
                    ? t("webToolsApiKeyConfiguredPlaceholder")
                    : t("webToolsApiKeyPlaceholder")
                }
                autoComplete="new-password"
                className={`${INPUT_CLASS} font-mono`}
                style={INPUT_STYLE}
              />
            </div>
          )}
        </div>
      </section>

      {/* web_search */}
      <section className="space-y-2.5">
        <span
          className="block text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("webToolsSearchTitle")}
        </span>
        <div
          className="space-y-2.5 rounded-xl border p-3.5"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-surface)",
          }}
        >
          <SelectField
            value={searchMode}
            options={[
              { value: "disabled", label: t("webToolsDisabled") },
              { value: "deepseek_api", label: t("webToolsBackendDeepseek") },
            ]}
            onValueChange={setSearchMode}
            className="w-full"
          />

          {searchMode === "deepseek_api" && (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <input
                type="text"
                value={searchBaseUrl}
                onChange={(e) => setSearchBaseUrl(e.target.value)}
                placeholder={DEFAULT_BASE_URL}
                className={`${INPUT_CLASS} font-mono`}
                style={INPUT_STYLE}
              />
              <input
                type="password"
                value={searchApiKey}
                onChange={(e) => setSearchApiKey(e.target.value)}
                placeholder={
                  searchHasKey
                    ? t("webToolsApiKeyConfiguredPlaceholder")
                    : t("webToolsApiKeyPlaceholder")
                }
                autoComplete="new-password"
                className={`${INPUT_CLASS} font-mono`}
                style={INPUT_STYLE}
              />
            </div>
          )}
        </div>
      </section>

      {/* Limits */}
      <section className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <label className="space-y-1">
          <span
            className="block text-[11.5px]"
            style={{ color: "var(--text-secondary)" }}
          >
            {t("webToolsTimeoutLabel")}
          </span>
          <input
            type="number"
            min={2000}
            max={120000}
            step={1000}
            value={timeoutMs}
            onChange={(e) => setTimeoutMs(e.target.value)}
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
        </label>
        <label className="space-y-1">
          <span
            className="block text-[11.5px]"
            style={{ color: "var(--text-secondary)" }}
          >
            {t("webToolsMaxCharsLabel")}
          </span>
          <input
            type="number"
            min={1000}
            max={48000}
            step={1000}
            value={maxChars}
            onChange={(e) => setMaxChars(e.target.value)}
            className={`${INPUT_CLASS} font-mono`}
            style={INPUT_STYLE}
          />
        </label>
      </section>

      <div className="flex justify-end">
        <Button
          type="button"
          disabled={saving}
          onClick={() => void handleSave()}
          className="inline-flex h-8 items-center rounded-lg px-3.5 text-[12px] font-medium disabled:opacity-50"
          style={{
            backgroundColor: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          {saving ? t("saving") : t("saveChanges")}
        </Button>
      </div>
    </div>
  );
}

export const webToolsSettingsSection: SettingsSectionDefinition = {
  id: "web-tools",
  labelKey: "webToolsTab",
  Icon: Globe,
  panelClassName: "space-y-3",
  render: (ctx) => <WebToolsSettingsTab {...ctx} />,
};
