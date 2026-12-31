import type { McpServerConfig, McpToolLoading } from "../../api/types";

export interface KeyValueRow {
  id: string;
  key: string;
  value: string;
}

let nextRowId = 1;

export function createKeyValueRow(key = "", value = ""): KeyValueRow {
  const id = `kv-${nextRowId}`;
  nextRowId += 1;
  return { id, key, value };
}

export interface McpFormDraft {
  id: string;
  description: string;
  transportType: "stdio" | "http";
  command: string;
  argsText: string;
  cwd: string;
  envRows: KeyValueRow[];
  url: string;
  credentialId: string;
  headerRows: KeyValueRow[];
  toolLoading: McpToolLoading;
  startupTimeoutMs: string;
  callTimeoutMs: string;
}

export const DEFAULT_STARTUP_TIMEOUT_MS = 30_000;
export const DEFAULT_CALL_TIMEOUT_MS = 90_000;

export function recordToRows(record: Record<string, string>): KeyValueRow[] {
  return Object.entries(record).map(([key, value]) =>
    createKeyValueRow(key, value),
  );
}

export function rowsToRecord(rows: readonly KeyValueRow[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (const row of rows) {
    const k = row.key.trim();
    if (!k) continue;
    out[k] = row.value;
  }
  return out;
}

export function parseTimeoutMs(raw: string, fallback: number): number {
  const parsed = Number.parseInt(raw.trim(), 10);
  if (!Number.isFinite(parsed) || parsed <= 0) return fallback;
  return parsed;
}

export function createDraftFromConfig(
  config: McpServerConfig | null,
): McpFormDraft {
  if (!config) {
    return {
      id: "",
      description: "",
      transportType: "stdio",
      command: "",
      argsText: "",
      cwd: "",
      envRows: [],
      url: "",
      credentialId: "",
      headerRows: [],
      toolLoading: "on_demand",
      startupTimeoutMs: String(DEFAULT_STARTUP_TIMEOUT_MS),
      callTimeoutMs: String(DEFAULT_CALL_TIMEOUT_MS),
    };
  }

  if (config.transport.type === "stdio") {
    return {
      id: config.id,
      description: config.description,
      transportType: "stdio",
      command: config.transport.command,
      argsText: config.transport.args.join("\n"),
      cwd: config.transport.cwd ?? "",
      envRows: recordToRows(config.transport.env),
      url: "",
      credentialId: "",
      headerRows: [],
      toolLoading: config.tool_loading,
      startupTimeoutMs: String(config.startup_timeout_ms),
      callTimeoutMs: String(config.call_timeout_ms),
    };
  }

  return {
    id: config.id,
    description: config.description,
    transportType: "http",
    command: "",
    argsText: "",
    cwd: "",
    envRows: [],
    url: config.transport.url,
    credentialId: config.transport.credential_id ?? "",
    headerRows: recordToRows(config.transport.headers),
    toolLoading: config.tool_loading,
    startupTimeoutMs: String(config.startup_timeout_ms),
    callTimeoutMs: String(config.call_timeout_ms),
  };
}

export function buildConfigFromDraft(
  draft: McpFormDraft,
  enabled: boolean,
): McpServerConfig {
  const args = draft.argsText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);

  const transport =
    draft.transportType === "stdio"
      ? {
          type: "stdio" as const,
          command: draft.command.trim(),
          args,
          ...(draft.cwd.trim() ? { cwd: draft.cwd.trim() } : {}),
          env: rowsToRecord(draft.envRows),
        }
      : {
          type: "http" as const,
          url: draft.url.trim(),
          ...(draft.credentialId.trim()
            ? { credential_id: draft.credentialId.trim() }
            : {}),
          headers: rowsToRecord(draft.headerRows),
        };

  return {
    id: draft.id.trim(),
    enabled,
    description: draft.description.trim(),
    transport,
    tool_loading: draft.toolLoading,
    startup_timeout_ms: parseTimeoutMs(
      draft.startupTimeoutMs,
      DEFAULT_STARTUP_TIMEOUT_MS,
    ),
    call_timeout_ms: parseTimeoutMs(
      draft.callTimeoutMs,
      DEFAULT_CALL_TIMEOUT_MS,
    ),
  };
}
