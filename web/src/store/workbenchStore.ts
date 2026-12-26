import { create } from "zustand";
import { apiFetch, appendAuthTokenToUrl, loadApiToken, saveApiToken } from "../lib/auth";
import { getDomainPlugins } from "../sdk/registry";
import type {
  ChatMessageRecord,
  CredentialInfo,
  DiscoveredModelInfo,
  RuntimeConfigPatch,
  RuntimeConfigUpdateResponse,
  RuntimeConfigView,
  ServerSseEvent,
  SessionMode,
  SteerIntent,
  UploadedFileItem,
  WorkbenchSession,
} from "../types/protocol";

export type InterjectMode = "immediate" | "wait";

const INTERJECT_MODE_STORAGE_KEY = "rustagent:interject-mode:v1";

function loadInterjectMode(): InterjectMode {
  try {
    const raw = window.localStorage.getItem(INTERJECT_MODE_STORAGE_KEY);
    return raw === "wait" ? "wait" : "immediate";
  } catch {
    return "immediate";
  }
}

function saveInterjectMode(mode: InterjectMode) {
  try {
    window.localStorage.setItem(INTERJECT_MODE_STORAGE_KEY, mode);
  } catch {
    // Ignore storage quota or private-mode errors
  }
}

const SSE_RECONNECT_DELAYS_MS = [500, 1000, 2000, 5000] as const;
const MAX_PENDING_EVENTS_PER_SESSION = 128;

let sseReconnectTimer: ReturnType<typeof setTimeout> | null = null;
let sseReconnectAttempt = 0;
const pendingEventsBySession = new Map<string, ServerSseEvent[]>();

function clearSseReconnectTimer() {
  if (sseReconnectTimer !== null) {
    clearTimeout(sseReconnectTimer);
    sseReconnectTimer = null;
  }
}

function parseSeqFromMessageEvent(evt: MessageEvent): number | null {
  const idNum = Number(evt.lastEventId);
  if (Number.isFinite(idNum) && idNum >= 0 && evt.lastEventId !== "") {
    return idNum;
  }
  try {
    const data = JSON.parse(evt.data) as { latest_seq?: unknown };
    if (typeof data.latest_seq === "number" && Number.isFinite(data.latest_seq)) {
      return data.latest_seq;
    }
  } catch {
    // Ignore non-JSON control payloads
  }
  return null;
}

export type SseStatus = "idle" | "connecting" | "open" | "reconnecting";

export interface ReconcileSummary {
  added: string[];
  reloaded: string[];
  removed: string[];
}

export interface WorkbenchState {
  apiBase: string;
  apiToken: string;
  connected: boolean;
  connectionError: string | null;
  sseStatus: SseStatus;
  lastEventSeq: number;
  theme: "light" | "dark";
  sidebarOpen: boolean;
  inspectorOpen: boolean;
  workspaceFilter: string;
  steerIntent: SteerIntent;
  interjectMode: InterjectMode;
  sessions: WorkbenchSession[];
  activeSessionId: string;
  eventSource: EventSource | null;
  runtimeConfig: RuntimeConfigView | null;
  lastReconcile: ReconcileSummary | null;

  setApiBase: (base: string) => void;
  setApiToken: (token: string) => void;
  setConnectionError: (error: string | null) => void;
  updateSession: (
    sessionId: string,
    updater: (sess: WorkbenchSession) => WorkbenchSession,
  ) => void;
  toggleTheme: () => void;
  setSidebarOpen: (open: boolean) => void;
  setInspectorOpen: (open: boolean) => void;
  setWorkspaceFilter: (f: string) => void;
  setSteerIntent: (i: SteerIntent) => void;
  setInterjectMode: (mode: InterjectMode) => void;
  selectSession: (id: string) => void;
  refreshSessionsSnapshot: () => Promise<boolean>;
  syncFromServer: () => Promise<void>;
  fetchRuntimeConfig: () => Promise<void>;
  patchRuntimeConfig: (patch: RuntimeConfigPatch) => Promise<{ ok: boolean; error?: string }>;
  patchPluginSection: (
    pluginId: string,
    values: Record<string, unknown>,
  ) => Promise<{ ok: boolean; reloaded?: string[]; error?: string }>;
  switchActiveModel: (providerName: string, model: string) => Promise<{ ok: boolean; error?: string }>;
  setCredential: (keyRef: string, secret: string) => Promise<{ ok: boolean; info?: CredentialInfo; error?: string }>;
  unsetCredential: (keyRef: string) => Promise<{ ok: boolean; info?: CredentialInfo; error?: string }>;
  discoverProviderModels: (params: {
    baseUrl: string;
    apiKeyEnv?: string;
    apiKeyOverride?: string;
  }) => Promise<{
    ok: boolean;
    models: string[];
    details: DiscoveredModelInfo[];
    error?: string;
  }>;
  connectGlobalSse: () => void;
  connectSse: (sessionId: string) => void;
  createSession: (
    mode: SessionMode,
    url: string,
    prompt: string,
    files?: File[],
  ) => Promise<{ ok: boolean; session?: WorkbenchSession; error?: string }>;
  uploadSessionFiles: (
    sessionId: string,
    files: File[],
  ) => Promise<{ ok: boolean; files: UploadedFileItem[]; error?: string }>;
  deleteSession: (id: string) => Promise<{ ok: boolean; nextSession?: WorkbenchSession; error?: string }>;
  sendSteering: (
    text: string,
    intentOverride?: SteerIntent,
    attachments?: UploadedFileItem[],
  ) => Promise<void>;
  togglePause: () => Promise<void>;
  stopSession: () => Promise<void>;
  applySseEvent: (ev: ServerSseEvent) => void;
}

export const useWorkbenchStore = create<WorkbenchState>((set, get) => ({
  apiBase: "",
  apiToken: loadApiToken(),
  connected: false,
  connectionError: null,
  sseStatus: "idle",
  lastEventSeq: 0,
  theme: "light",
  sidebarOpen: true,
  inspectorOpen: false,
  workspaceFilter: "all",
  steerIntent: "hint",
  interjectMode: loadInterjectMode(),
  sessions: [],
  activeSessionId: "",
  eventSource: null,
  runtimeConfig: null,
  lastReconcile: null,

  setApiBase: (apiBase) => set({ apiBase }),

  setApiToken: (token) => {
    const trimmed = token.trim();
    saveApiToken(trimmed);
    const existing = get().eventSource;
    if (existing) {
      existing.close();
      set({ apiToken: trimmed, eventSource: null });
      get().connectGlobalSse();
    } else {
      set({ apiToken: trimmed });
    }
  },

  setConnectionError: (connectionError) => set({ connectionError }),

  updateSession: (sessionId, updater) =>
    set((s) => ({
      sessions: s.sessions.map((sess) => (sess.id === sessionId ? updater(sess) : sess)),
    })),

  toggleTheme: () =>
    set((s) => {
      const next = s.theme === "light" ? "dark" : "light";
      document.documentElement.setAttribute("data-theme", next);
      return { theme: next };
    }),

  setSidebarOpen: (sidebarOpen) => set({ sidebarOpen }),
  setInspectorOpen: (inspectorOpen) => set({ inspectorOpen }),
  setWorkspaceFilter: (workspaceFilter) => set({ workspaceFilter }),
  setSteerIntent: (steerIntent) => set({ steerIntent }),
  setInterjectMode: (interjectMode) => {
    saveInterjectMode(interjectMode);
    set({ interjectMode });
  },

  selectSession: (id) => {
    set({ activeSessionId: id });
    if (get().connected && !get().eventSource) {
      get().connectGlobalSse();
    }
  },

  fetchRuntimeConfig: async () => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/runtime/config`);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const cfg = (await res.json()) as RuntimeConfigView;
      set({ runtimeConfig: cfg });
    } catch (e) {
      set({
        connectionError: e instanceof Error ? `读取运行期配置失败: ${e.message}` : "读取运行期配置失败",
      });
    }
  },

  patchRuntimeConfig: async (patch) => {
    const { apiBase } = get();
    const base = apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/runtime/config`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(patch),
      });
      if (!res.ok) {
        const errText = await res.text();
        return { ok: false, error: errText || `HTTP ${res.status}` };
      }
      const data = (await res.json()) as RuntimeConfigUpdateResponse;
      set({
        connected: true,
        connectionError: null,
        runtimeConfig: data.config,
        lastReconcile: {
          added: data.added,
          reloaded: data.reloaded,
          removed: data.removed,
        },
      });
      return { ok: true };
    } catch (e) {
      const msg = e instanceof Error ? e.message : "网络请求失败";
      set({ connected: false, connectionError: `热更新失败: ${msg}` });
      return { ok: false, error: msg };
    }
  },

  patchPluginSection: async (pluginId, values) => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/config/sections/${encodeURIComponent(pluginId)}`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(values),
      });
      if (!res.ok) {
        const errText = await res.text();
        return { ok: false, error: errText || `HTTP ${res.status}` };
      }
      const data = (await res.json()) as RuntimeConfigUpdateResponse;
      set({
        connected: true,
        connectionError: null,
        runtimeConfig: data.config,
        lastReconcile: {
          added: data.added,
          reloaded: data.reloaded,
          removed: data.removed,
        },
      });
      return { ok: true, reloaded: data.reloaded };
    } catch (e) {
      const msg = e instanceof Error ? e.message : "网络请求失败";
      return { ok: false, error: msg };
    }
  },

  switchActiveModel: async (providerName, model) => {
    return get().patchRuntimeConfig({
      defaultProvider: providerName,
      activeModel: model,
    });
  },

  setCredential: async (keyRef, secret) => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/credentials/${encodeURIComponent(keyRef)}`, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ secret }),
      });
      if (!res.ok) {
        const errText = await res.text();
        return { ok: false, error: errText || `HTTP ${res.status}` };
      }
      const info = (await res.json()) as CredentialInfo;
      await get().fetchRuntimeConfig();
      return { ok: true, info };
    } catch (e) {
      return { ok: false, error: e instanceof Error ? e.message : "保存密钥失败" };
    }
  },

  unsetCredential: async (keyRef) => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/credentials/${encodeURIComponent(keyRef)}`, {
        method: "DELETE",
      });
      if (!res.ok) {
        const errText = await res.text();
        return { ok: false, error: errText || `HTTP ${res.status}` };
      }
      const info = (await res.json()) as CredentialInfo;
      await get().fetchRuntimeConfig();
      return { ok: true, info };
    } catch (e) {
      return { ok: false, error: e instanceof Error ? e.message : "清除密钥失败" };
    }
  },

  discoverProviderModels: async ({ baseUrl, apiKeyEnv, apiKeyOverride }) => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/providers/discover-models`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          baseUrl,
          apiKeyEnv: apiKeyEnv || undefined,
          apiKeyOverride: apiKeyOverride || undefined,
        }),
      });
      if (!res.ok) {
        const errText = await res.text();
        return { ok: false, models: [], details: [], error: errText || `HTTP ${res.status}` };
      }
      const data = (await res.json()) as {
        models?: string[];
        details?: DiscoveredModelInfo[];
      };
      return {
        ok: true,
        models: data.models ?? [],
        details: data.details ?? [],
      };
    } catch (e) {
      return {
        ok: false,
        models: [],
        details: [],
        error: e instanceof Error ? e.message : "拉取模型列表失败",
      };
    }
  },

  refreshSessionsSnapshot: async () => {
    const base = get().apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/sessions`);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const list = (await res.json()) as WorkbenchSession[];
      const prevActive = get().activeSessionId;
      const nextActive = list.find((s) => s.id === prevActive)?.id ?? prevActive;
      pendingEventsBySession.clear();

      set({
        connected: true,
        connectionError: null,
        sessions: list,
        activeSessionId: nextActive,
      });
      return true;
    } catch (e) {
      set({
        connected: false,
        connectionError:
          e instanceof Error ? `无法连接后端服务 (${e.message})` : "无法连接 RustAgent 后端服务",
      });
      return false;
    }
  },

  syncFromServer: async () => {
    const ok = await get().refreshSessionsSnapshot();
    if (!ok) {
      clearSseReconnectTimer();
      const prevEs = get().eventSource;
      if (prevEs) prevEs.close();
      set({ eventSource: null, sseStatus: "idle" });
      return;
    }
    await get().fetchRuntimeConfig();
    get().connectGlobalSse();
  },

  connectGlobalSse: () => {
    clearSseReconnectTimer();
    const existing = get().eventSource;
    if (existing && existing.readyState !== EventSource.CLOSED) {
      return;
    }
    if (existing) {
      existing.close();
    }

    const base = get().apiBase.replace(/\/$/, "");
    const cursor = get().lastEventSeq;
    const rawUrl = cursor > 0 ? `${base}/api/events?after_seq=${cursor}` : `${base}/api/events`;
    const url = appendAuthTokenToUrl(rawUrl);
    try {
      const es = new EventSource(url);
      set({
        eventSource: es,
        sseStatus: sseReconnectAttempt > 0 ? "reconnecting" : "connecting",
      });

      es.onopen = () => {
        sseReconnectAttempt = 0;
        set({ connected: true, connectionError: null, sseStatus: "open" });
      };

      es.addEventListener("ready", (raw) => {
        const seq = parseSeqFromMessageEvent(raw as MessageEvent);
        sseReconnectAttempt = 0;
        set((s) => ({
          connected: true,
          connectionError: null,
          sseStatus: "open",
          lastEventSeq: seq !== null ? Math.max(s.lastEventSeq, seq) : s.lastEventSeq,
        }));
      });

      es.addEventListener("resync", (raw) => {
        const seq = parseSeqFromMessageEvent(raw as MessageEvent);
        sseReconnectAttempt = 0;
        set({
          connected: true,
          connectionError: null,
          sseStatus: "open",
          lastEventSeq: seq ?? 0,
        });
        void get().refreshSessionsSnapshot();
      });

      es.onmessage = (msg) => {
        const seq = parseSeqFromMessageEvent(msg);
        if (seq !== null && seq > 0) {
          if (seq <= get().lastEventSeq) {
            return;
          }
          set({ lastEventSeq: seq });
        }
        try {
          const ev = JSON.parse(msg.data) as ServerSseEvent;
          get().applySseEvent(ev);
        } catch {
          // Ignore malformed keepalive frames
        }
      };

      es.onerror = () => {
        if (get().eventSource !== es) {
          es.close();
          return;
        }
        es.close();
        const delay =
          SSE_RECONNECT_DELAYS_MS[Math.min(sseReconnectAttempt, SSE_RECONNECT_DELAYS_MS.length - 1)];
        sseReconnectAttempt += 1;
        set({ eventSource: null, sseStatus: "reconnecting" });
        clearSseReconnectTimer();
        sseReconnectTimer = setTimeout(() => {
          sseReconnectTimer = null;
          get().connectGlobalSse();
        }, delay);
      };
    } catch {
      set({ eventSource: null, sseStatus: "idle" });
    }
  },

  connectSse: (_sessionId) => {
    get().connectGlobalSse();
  },

  uploadSessionFiles: async (sessionId, files) => {
    if (!files.length) return { ok: true, files: [] };
    const base = get().apiBase.replace(/\/$/, "");
    const form = new FormData();
    for (const file of files) {
      form.append("file", file, file.name);
    }
    try {
      const res = await apiFetch(`${base}/api/sessions/${encodeURIComponent(sessionId)}/files`, {
        method: "POST",
        body: form,
      });
      if (!res.ok) {
        const errText = await res.text();
        const msg = errText || `HTTP ${res.status}`;
        set({ connectionError: `上传文件失败: ${msg}` });
        return { ok: false, files: [], error: msg };
      }
      const uploaded = (await res.json()) as UploadedFileItem[];
      set((s) => ({
        sessions: s.sessions.map((sess) =>
          sess.id === sessionId
            ? { ...sess, uploads: [...(sess.uploads ?? []), ...uploaded] }
            : sess,
        ),
      }));
      return { ok: true, files: uploaded };
    } catch (e) {
      const msg = e instanceof Error ? e.message : "网络请求失败";
      set({ connectionError: `上传文件失败: ${msg}` });
      return { ok: false, files: [], error: msg };
    }
  },

  createSession: async (mode, url, prompt, files = []) => {
    const base = get().apiBase.replace(/\/$/, "");
    const cleanPrompt = prompt.trim();
    const cleanUrl = url.trim();
    const hasFiles = files.length > 0;
    if (!cleanPrompt && !cleanUrl && !hasFiles) {
      return { ok: false, error: "请输入任务目标、目标链接或上传附件" };
    }

    try {
      const res = await apiFetch(`${base}/api/sessions`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          mode,
          url: cleanUrl,
          prompt: cleanPrompt || (hasFiles ? "请分析上传的附件" : ""),
          deferStart: hasFiles,
        }),
      });
      if (!res.ok) {
        const errText = await res.text();
        const msg = errText || `HTTP ${res.status}`;
        set({ connectionError: `创建会话失败: ${msg}` });
        return { ok: false, error: msg };
      }
      let created = (await res.json()) as WorkbenchSession;
      if (hasFiles) {
        const up = await get().uploadSessionFiles(created.id, files);
        if (!up.ok) {
          return { ok: false, error: up.error ?? "附件上传失败" };
        }
        created = {
          ...created,
          uploads: up.files,
          messages: created.messages.map((m, idx) =>
            idx === 0 ? { ...m, attachments: up.files } : m,
          ),
        };
        await apiFetch(`${base}/api/sessions/${encodeURIComponent(created.id)}/control`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ action: "start" }),
        });
      }
      set((s) => ({
        connected: true,
        connectionError: null,
        sessions: [created, ...s.sessions.filter((x) => x.id !== created.id)],
        activeSessionId: created.id,
      }));
      const buffered = pendingEventsBySession.get(created.id);
      if (buffered && buffered.length > 0) {
        pendingEventsBySession.delete(created.id);
        for (const ev of buffered) {
          get().applySseEvent(ev);
        }
      }
      get().connectGlobalSse();
      return { ok: true, session: created };
    } catch (e) {
      const msg = e instanceof Error ? e.message : "网络请求失败";
      set({ connected: false, connectionError: `创建会话失败: ${msg}` });
      return { ok: false, error: msg };
    }
  },

  deleteSession: async (id) => {
    const { apiBase, activeSessionId, sessions } = get();
    const base = apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/sessions/${encodeURIComponent(id)}`, {
        method: "DELETE",
      });
      if (!res.ok && res.status !== 404) {
        const msg = `删除会话失败: HTTP ${res.status}`;
        set({ connectionError: msg });
        return { ok: false, error: msg };
      }
      pendingEventsBySession.delete(id);
      const remaining = sessions.filter((x) => x.id !== id);
      const deletingActive = activeSessionId === id;
      const nextSession = deletingActive ? remaining[0] : sessions.find((x) => x.id === activeSessionId);
      const nextActive = deletingActive ? (remaining[0]?.id ?? "") : activeSessionId;
      set({
        sessions: remaining,
        activeSessionId: nextActive,
      });
      return { ok: true, nextSession };
    } catch (e) {
      const msg = e instanceof Error ? `删除会话失败: ${e.message}` : "删除会话失败";
      set({ connectionError: msg });
      return { ok: false, error: msg };
    }
  },

  sendSteering: async (rawText, intentOverride, attachments = []) => {
    const { activeSessionId, steerIntent: storeIntent, apiBase } = get();
    if (!activeSessionId) return;
    const intent = intentOverride ?? storeIntent;
    const text = rawText.trim();
    if (!text && intent !== "progress" && attachments.length === 0) return;

    const finalText =
      text ||
      (attachments.length > 0
        ? "请分析我上传的附件"
        : "汇报当前已验证的发现与阻塞点。");
    const userMsg: ChatMessageRecord = {
      id: `u-${Date.now()}`,
      role: "user",
      tag:
        intent === "hint"
          ? "线索注入 · SessionInbox"
          : intent === "dispatch"
            ? "派发步骤 · Dispatch"
            : "询问进度",
      text: finalText,
      attachments: attachments.length > 0 ? attachments : undefined,
      createdAtMs: Date.now(),
    };

    set((s) => ({
      sessions: s.sessions.map((sess) =>
        sess.id === activeSessionId
          ? { ...sess, messages: [...sess.messages, userMsg] }
          : sess,
      ),
    }));

    const base = apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/sessions/${encodeURIComponent(activeSessionId)}/inbox`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ intent, content: finalText, attachments }),
      });
      if (!res.ok) {
        const errText = await res.text();
        set({ connectionError: `发送指令失败: ${errText || `HTTP ${res.status}`}` });
      }
    } catch (e) {
      set({
        connectionError: e instanceof Error ? `发送指令失败: ${e.message}` : "发送指令失败",
      });
    }
  },

  togglePause: async () => {
    const { activeSessionId, apiBase } = get();
    const current = get().sessions.find((x) => x.id === activeSessionId);
    if (!current) return;
    const action = current.status === "running" ? "pause" : "resume";
    const base = apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/sessions/${encodeURIComponent(activeSessionId)}/control`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ action }),
      });
      if (!res.ok) {
        set({ connectionError: `控制会话失败: HTTP ${res.status}` });
      }
    } catch (e) {
      set({
        connectionError: e instanceof Error ? `控制会话失败: ${e.message}` : "控制会话失败",
      });
    }
  },

  stopSession: async () => {
    const { activeSessionId, apiBase } = get();
    if (!activeSessionId) return;
    const base = apiBase.replace(/\/$/, "");
    try {
      const res = await apiFetch(`${base}/api/sessions/${encodeURIComponent(activeSessionId)}/control`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ action: "stop" }),
      });
      if (!res.ok) {
        set({ connectionError: `强制终止任务失败: HTTP ${res.status}` });
      }
    } catch (e) {
      set({
        connectionError: e instanceof Error ? `强制终止任务失败: ${e.message}` : "强制终止任务失败",
      });
    }
  },

  applySseEvent: (ev) => {
    const hasSession = get().sessions.some((sess) => sess.id === ev.session_id);
    if (!hasSession && ev.session_id) {
      const queue = pendingEventsBySession.get(ev.session_id) ?? [];
      if (queue.length < MAX_PENDING_EVENTS_PER_SESSION) {
        queue.push(ev);
        pendingEventsBySession.set(ev.session_id, queue);
      }
      return;
    }
    set((s) => ({
      sessions: s.sessions.map((sess) => {
        if (sess.id !== ev.session_id) return sess;
        switch (ev.type) {
          case "token.delta": {
            const deltaEv = ev as Extract<ServerSseEvent, { type: "token.delta" }>;
            const exists = sess.messages.some((m) => m.id === deltaEv.message_id);
            const messages = exists
              ? sess.messages.map((m) => {
                  if (m.id !== deltaEv.message_id) return m;
                  const prevParts = m.parts ? [...m.parts] : [];
                  const lastPart = prevParts[prevParts.length - 1];
                  if (deltaEv.channel === "reasoning") {
                    if (lastPart && lastPart.type === "reasoning") {
                      prevParts[prevParts.length - 1] = {
                        type: "reasoning",
                        text: lastPart.text + deltaEv.delta,
                      };
                    } else if (deltaEv.delta) {
                      prevParts.push({ type: "reasoning", text: deltaEv.delta });
                    }
                    return {
                      ...m,
                      reasoning: (m.reasoning || "") + deltaEv.delta,
                      parts: prevParts,
                    };
                  }
                  if (lastPart && lastPart.type === "text") {
                    prevParts[prevParts.length - 1] = {
                      type: "text",
                      text: lastPart.text + deltaEv.delta,
                    };
                  } else if (deltaEv.delta) {
                    prevParts.push({ type: "text", text: deltaEv.delta });
                  }
                  return { ...m, text: m.text + deltaEv.delta, parts: prevParts };
                })
              : [
                  ...sess.messages,
                  {
                    id: deltaEv.message_id,
                    role: "assistant" as const,
                    model: s.runtimeConfig?.activeModel || undefined,
                    text: deltaEv.channel === "text" ? deltaEv.delta : "",
                    reasoning: deltaEv.channel === "reasoning" ? deltaEv.delta : undefined,
                    parts: deltaEv.delta
                      ? [
                          deltaEv.channel === "reasoning"
                            ? { type: "reasoning" as const, text: deltaEv.delta }
                            : { type: "text" as const, text: deltaEv.delta },
                        ]
                      : [],
                    createdAtMs: Date.now(),
                  },
                ];
            return { ...sess, messages };
          }
          case "tool.lifecycle": {
            const toolEv = ev as Extract<ServerSseEvent, { type: "tool.lifecycle" }>;
            const exists = sess.messages.some((m) => m.id === toolEv.message_id);
            const messages = exists
              ? sess.messages.map((m) => {
                  if (m.id !== toolEv.message_id) return m;
                  const prevTools = m.tools ?? [];
                  const found = prevTools.some((t) => t.id === toolEv.tool.id);
                  const nextTools = found
                    ? prevTools.map((t) => (t.id === toolEv.tool.id ? toolEv.tool : t))
                    : [...prevTools, toolEv.tool];
                  const prevParts = m.parts ? [...m.parts] : [];
                  const hasToolPart = prevParts.some(
                    (p) => p.type === "tool" && p.callId === toolEv.tool.id,
                  );
                  if (!hasToolPart) {
                    prevParts.push({ type: "tool", callId: toolEv.tool.id });
                  }
                  return { ...m, tools: nextTools, parts: prevParts };
                })
              : [
                  ...sess.messages,
                  {
                    id: toolEv.message_id,
                    role: "assistant" as const,
                    model: s.runtimeConfig?.activeModel || undefined,
                    text: "",
                    tools: [toolEv.tool],
                    parts: [{ type: "tool" as const, callId: toolEv.tool.id }],
                    createdAtMs: Date.now(),
                  },
                ];
            return { ...sess, messages };
          }
          case "board.snapshot": {
            const boardEv = ev as Extract<ServerSseEvent, { type: "board.snapshot" }>;
            return {
              ...sess,
              board: boardEv.board,
              plan: boardEv.plan,
              jobs: boardEv.jobs,
              step: boardEv.step,
              progress: boardEv.progress,
              contextPct: boardEv.context_pct,
            };
          }
          case "inbox.ack": {
            const inboxEv = ev as Extract<ServerSseEvent, { type: "inbox.ack" }>;
            return {
              ...sess,
              inbox: [inboxEv.item, ...sess.inbox.filter((x) => x.id !== inboxEv.item.id)],
            };
          }
          case "audit.event": {
            const auditEv = ev as Extract<ServerSseEvent, { type: "audit.event" }>;
            return { ...sess, audit: [auditEv.entry, ...sess.audit] };
          }
          case "session.status": {
            const statusEv = ev as Extract<ServerSseEvent, { type: "session.status" }>;
            return { ...sess, status: statusEv.status };
          }
          default: {
            for (const plugin of getDomainPlugins()) {
              if (!plugin.reduceSseEvent) continue;
              try {
                const next = plugin.reduceSseEvent(sess, ev);
                if (next) return next;
              } catch (err) {
                console.error(`[domain-plugin:${plugin.id}] reduceSseEvent failed`, err);
              }
            }
            return sess;
          }
        }
      }),
    }));
  },
}));
