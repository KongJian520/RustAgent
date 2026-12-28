import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { ApiError } from "../../api/client";
import { listPresets } from "../../api/presets";
import { listProviders } from "../../api/providers";
import {
  compactSession as compactSessionApi,
  controlSession,
  createSession,
  deleteSession,
  getSession,
  listSessions,
  submitInbox,
  updateSession as updateSessionApi,
} from "../../api/sessions";
import type {
  ContextCompaction,
  PresetInfo,
  PresetListResponse,
  ProviderResponse,
  SessionRecord,
  SessionSummary,
  UpdateSessionRequest,
} from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import { useEventStream } from "../../hooks/useEventStream";
import {
  chatReducer,
  initialChatState,
  shouldNotifyTurnFailure,
  type ChatState,
} from "./chatReducer";
import { resolveDefaultPresetId } from "./presets";

export type SessionLoadState =
  | { status: "idle" }
  | { status: "loading"; sessionId: string }
  | { status: "ready"; sessionId: string }
  | { status: "not_found"; sessionId: string }
  | { status: "error"; sessionId: string; message: string };

interface WorkspaceContextValue {
  state: ChatState;
  orderedSessions: SessionSummary[];
  providers: ProviderResponse[];
  presets: PresetInfo[];
  selectedProviderId: string;
  selectedModelId: string;
  selectedPresetId: string;
  loadingList: boolean;
  loadState: SessionLoadState;
  sending: boolean;
  stopping: boolean;
  compacting: boolean;
  settingsOpen: boolean;
  setSettingsOpen: (open: boolean) => void;
  getDraft: (sessionId: string | null) => string;
  setDraft: (sessionId: string | null, value: string) => void;
  selectModel: (providerId: string, modelId: string) => void;
  selectPreset: (presetId: string) => void;
  syncModelFromSession: (sessionId: string) => void;
  loadSessionDetail: (sessionId: string) => Promise<SessionRecord | null>;
  refreshProviders: () => Promise<void>;
  sendMessage: (
    sessionId: string | null,
    content: string,
    onSessionCreated: (createdId: string) => void,
  ) => Promise<void>;
  regenerateMessage: (sessionId: string, content: string) => Promise<void>;
  dismissStoppedRun: (sessionId: string) => void;
  stopSession: (sessionId: string) => Promise<void>;
  compactSession: (sessionId: string) => Promise<boolean>;
  removeSession: (sessionId: string) => Promise<boolean>;
  updateSession: (
    sessionId: string,
    input: UpdateSessionRequest,
  ) => Promise<SessionSummary | null>;
  onToast: (kind: ToastKind, message: string) => void;
}

const WELCOME_DRAFT_KEY = "__welcome__";

function draftKeyFor(sessionId: string | null): string {
  return sessionId ?? WELCOME_DRAFT_KEY;
}

function generateSessionId(): string {
  const ts = Date.now().toString(36);
  const rand = Math.random().toString(36).slice(2, 6);
  return `s-${ts}-${rand}`;
}

function deriveSessionTitle(content: string): string {
  const firstLine = content.trim().split(/\r?\n/)[0] ?? "";
  return firstLine.length > 40 ? `${firstLine.slice(0, 40)}…` : firstLine;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

export function WorkspaceProvider({
  activeSessionId,
  onToast,
  children,
}: {
  activeSessionId: string | null;
  onToast: (kind: ToastKind, message: string) => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [state, dispatch] = useReducer(chatReducer, initialChatState);
  const [providers, setProviders] = useState<ProviderResponse[]>([]);
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [selectedModelId, setSelectedModelId] = useState("");
  const [selectedPresetId, setSelectedPresetId] = useState("");
  const [loadingList, setLoadingList] = useState(true);
  const [loadState, setLoadState] = useState<SessionLoadState>({
    status: "idle",
  });
  const [draftsByKey, setDraftsByKey] = useState<Record<string, string>>({});
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [streamKey, setStreamKey] = useState(0);
  // Cursor anchor for the active session's SSE connection. It is captured from
  // that session's loaded snapshot (or a resync high-water mark), never shared
  // across sessions because durable seqs are session-local.
  const [streamAnchor, setStreamAnchor] = useState<{
    sessionId: string;
    afterSeq: number;
  } | null>(null);

  const sendingRef = useRef(false);
  const compactingRef = useRef(false);
  const detailAbortRef = useRef<AbortController | null>(null);
  const activeSessionIdRef = useRef<string | null>(activeSessionId);
  activeSessionIdRef.current = activeSessionId;
  const stateRef = useRef<ChatState>(state);
  stateRef.current = state;

  const getDraft = useCallback(
    (sessionId: string | null) => draftsByKey[draftKeyFor(sessionId)] ?? "",
    [draftsByKey],
  );

  const setDraft = useCallback((sessionId: string | null, value: string) => {
    const key = draftKeyFor(sessionId);
    setDraftsByKey((prev) => {
      if (prev[key] === value) return prev;
      return { ...prev, [key]: value };
    });
  }, []);

  const loadSessionDetail = useCallback(
    async (
      sessionId: string,
      options?: { anchorStream?: boolean },
    ): Promise<SessionRecord | null> => {
      detailAbortRef.current?.abort();
      const controller = new AbortController();
      detailAbortRef.current = controller;
      setLoadState({ status: "loading", sessionId });
      try {
        const record = await getSession(sessionId, controller.signal);
        if (controller.signal.aborted) return null;
        dispatch({ type: "session_loaded", record });
        setSelectedProviderId(record.summary.provider_id);
        setSelectedModelId(record.summary.model);
        setLoadState({ status: "ready", sessionId });
        if (options?.anchorStream !== false) {
          // Never move the cursor behind live events that arrived while the
          // snapshot request was in flight.
          const cachedSeq = stateRef.current.sessions[sessionId]?.last_seq ?? 0;
          setStreamAnchor({
            sessionId,
            afterSeq: Math.max(record.last_seq, cachedSeq),
          });
        }
        return record;
      } catch (err) {
        if (controller.signal.aborted) return null;
        if (err instanceof ApiError && err.status === 404) {
          setLoadState({ status: "not_found", sessionId });
          return null;
        }
        const message = err instanceof Error ? err.message : String(err);
        setLoadState({ status: "error", sessionId, message });
        onToast("error", message);
        // Keep live updates working from the last cached snapshot if the
        // refresh failed transiently after the session had already loaded.
        const cached = stateRef.current.sessions[sessionId];
        if (cached && options?.anchorStream !== false) {
          setStreamAnchor({ sessionId, afterSeq: cached.last_seq });
        }
        return null;
      }
    },
    [onToast],
  );

  // Sync URL sessionId -> load detail / abort stale request
  useEffect(() => {
    setStreamAnchor((prev) =>
      prev && prev.sessionId === activeSessionId ? prev : null,
    );
    if (!activeSessionId) {
      detailAbortRef.current?.abort();
      detailAbortRef.current = null;
      setLoadState({ status: "idle" });
      return;
    }
    void loadSessionDetail(activeSessionId);
    return () => {
      detailAbortRef.current?.abort();
    };
  }, [activeSessionId, loadSessionDetail]);

  const refreshProviders = useCallback(async () => {
    const providerList = await listProviders();
    setProviders(providerList.providers);
    const current = providerList.providers.find(
      (p) => p.id === selectedProviderId,
    );
    const modelStillValid = Boolean(
      current?.models.some((m) => m.enabled && m.id === selectedModelId),
    );
    if (!current || !modelStillValid) {
      const first = providerList.providers.find((p) =>
        p.models.some((m) => m.enabled),
      );
      setSelectedProviderId(first?.id ?? "");
      setSelectedModelId(
        first?.default_model ?? first?.models.find((m) => m.enabled)?.id ?? "",
      );
    }
  }, [selectedProviderId, selectedModelId]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const initialId = activeSessionIdRef.current;
        const [sessionList, providerList, presetList] = await Promise.all([
          listSessions(),
          listProviders(),
          listPresets().catch(
            () => ({ presets: [] }) as PresetListResponse,
          ),
        ]);
        if (cancelled) return;
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        setProviders(providerList.providers);
        setPresets(presetList.presets);
        setSelectedPresetId(resolveDefaultPresetId(presetList.presets));
        const first = providerList.providers.find((p) =>
          p.models.some((m) => m.enabled),
        );
        if (first && !initialId) {
          setSelectedProviderId(first.id);
          const defaultModel =
            first.default_model ??
            first.models.find((m) => m.enabled)?.id ??
            "";
          setSelectedModelId(defaultModel);
        }
      } catch (err) {
        if (!cancelled) {
          onToast("error", err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (!cancelled) {
          setLoadingList(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [onToast]);

  const handleResync = useCallback(
    async (sessionId: string, highWaterSeq: number) => {
      if (activeSessionIdRef.current !== sessionId) return;
      let reloaded: SessionRecord | null = null;
      try {
        const sessionList = await listSessions();
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        if (activeSessionIdRef.current !== sessionId) return;
        reloaded = await loadSessionDetail(sessionId, { anchorStream: false });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
      if (activeSessionIdRef.current !== sessionId) return;
      const cachedSeq = stateRef.current.sessions[sessionId]?.last_seq ?? 0;
      // Only advance the dedup floor after the snapshot succeeded; otherwise a
      // failed fetch would permanently skip the events in between.
      const afterSeq = reloaded
        ? Math.max(highWaterSeq, reloaded.last_seq, cachedSeq)
        : cachedSeq;
      dispatch({
        type: "resync_reset",
        sessionId,
        highWaterSeq: afterSeq,
      });
      setStreamAnchor({ sessionId, afterSeq });
      setStreamKey((prev) => prev + 1);
    },
    [loadSessionDetail, onToast],
  );

  const activeStreamAnchor =
    activeSessionId && streamAnchor?.sessionId === activeSessionId
      ? streamAnchor
      : null;

  useEventStream({
    sessionId: activeStreamAnchor?.sessionId ?? null,
    connectionKey: streamKey,
    afterSeq: activeStreamAnchor?.afterSeq ?? null,
    onStatusChange: (status) =>
      dispatch({ type: "connection_changed", status }),
    onSessionEvent: (envelope) => {
      if (envelope.session_id === activeSessionIdRef.current) {
        if (
          envelope.event.type === "model_changed" ||
          envelope.event.type === "session_updated"
        ) {
          setSelectedProviderId(envelope.event.provider_id);
          setSelectedModelId(envelope.event.model);
        }
      }
      const errorToast = shouldNotifyTurnFailure(
        envelope,
        activeSessionIdRef.current,
        stateRef.current,
      );
      dispatch({ type: "durable_event", envelope });
      if (errorToast) {
        onToast("error", errorToast);
      }
    },
    onStreamDelta: (delta) => dispatch({ type: "stream_delta", delta }),
    onResync: (sessionId, payload) =>
      void handleResync(sessionId, payload.high_water_seq),
    onParseError: (sessionId) => void handleResync(sessionId, 0),
  });

  const hasRunningSessions = state.sessionOrder.some(
    (id) => state.sessions[id]?.summary.turn_status === "running",
  );
  useEffect(() => {
    if (!hasRunningSessions) return;
    const timer = window.setInterval(() => {
      void listSessions()
        .then((sessionList) =>
          dispatch({ type: "sessions_loaded", sessions: sessionList }),
        )
        .catch(() => undefined);
    }, 2000);
    return () => window.clearInterval(timer);
  }, [hasRunningSessions]);

  const selectModel = useCallback((providerId: string, modelId: string) => {
    setSelectedProviderId(providerId);
    setSelectedModelId(modelId);
  }, []);

  const selectPreset = useCallback(
    (presetId: string) => {
      if (presets.some((preset) => preset.id === presetId)) {
        setSelectedPresetId(presetId);
      }
    },
    [presets],
  );

  const syncModelFromSession = useCallback(
    (sessionId: string) => {
      const existing = state.sessions[sessionId]?.summary;
      if (existing) {
        setSelectedProviderId(existing.provider_id);
        setSelectedModelId(existing.model);
      }
    },
    [state.sessions],
  );

  const sendMessage = useCallback(
    async (
      sessionId: string | null,
      content: string,
      onSessionCreated: (createdId: string) => void,
    ) => {
      if (sendingRef.current) return;
      if (!selectedProviderId || !selectedModelId) {
        setSettingsOpen(true);
        return;
      }

      sendingRef.current = true;
      setSending(true);
      let targetSessionId = sessionId;
      let createdNewSession = false;

      try {
        if (!targetSessionId) {
          const created = await createSession({
            id: generateSessionId(),
            title: deriveSessionTitle(content),
            provider_id: selectedProviderId,
            model: selectedModelId,
            preset_id: selectedPresetId || undefined,
          });
          targetSessionId = created.id;
          createdNewSession = true;
          // Move the pending draft to the new session before navigating so it is
          // preserved if submitInbox fails.
          setDraftsByKey((prev) => ({
            ...prev,
            [WELCOME_DRAFT_KEY]: "",
            [created.id]: content,
          }));
          onSessionCreated(created.id);
        }

        await submitInbox(targetSessionId, {
          content,
          provider_id: selectedProviderId,
          model: selectedModelId,
        });

        // Clear draft only after inbox submission succeeds.
        setDraftsByKey((prev) => ({
          ...prev,
          [draftKeyFor(targetSessionId)]: "",
        }));
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
        if (!createdNewSession) {
          // Preserve draft in current session/welcome on failure.
          setDraftsByKey((prev) => ({
            ...prev,
            [draftKeyFor(sessionId)]: content,
          }));
        }
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [selectedProviderId, selectedModelId, selectedPresetId, onToast],
  );

  const stopSession = useCallback(
    async (sessionId: string) => {
      setStopping(true);
      try {
        await controlSession(sessionId, { action: "stop" });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        setStopping(false);
      }
    },
    [onToast],
  );

  const regenerateMessage = useCallback(
    async (sessionId: string, content: string) => {
      if (sendingRef.current) return;
      if (!selectedProviderId || !selectedModelId) {
        setSettingsOpen(true);
        return;
      }

      sendingRef.current = true;
      setSending(true);
      try {
        await submitInbox(sessionId, {
          content,
          provider_id: selectedProviderId,
          model: selectedModelId,
        });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [selectedProviderId, selectedModelId, onToast],
  );

  const dismissStoppedRun = useCallback((sessionId: string) => {
    dispatch({ type: "dismiss_stopped_run", sessionId });
  }, []);

  const compactSession = useCallback(
    async (sessionId: string): Promise<boolean> => {
      if (compactingRef.current) return false;
      compactingRef.current = true;
      setCompacting(true);
      try {
        const result = await compactSessionApi(sessionId);
        const compaction: ContextCompaction = {
          summary: result.summary,
          compacted_messages: result.compacted_messages,
          tokens_before: result.tokens_before,
          tokens_after: result.tokens_after,
        };
        dispatch({ type: "compaction_applied", sessionId, compaction });
        setDraftsByKey((prev) => {
          const key = draftKeyFor(sessionId);
          if (!(key in prev)) return prev;
          return { ...prev, [key]: "" };
        });
        onToast(
          "success",
          t("compactSuccess", {
            messages: result.compacted_messages,
            before: result.tokens_before,
            after: result.tokens_after,
          }),
        );
        return true;
      } catch (err) {
        if (
          err instanceof ApiError &&
          err.status === 409 &&
          err.code === "session_busy"
        ) {
          onToast("error", t("compactBusy"));
        } else if (err instanceof ApiError && err.status === 404) {
          onToast("error", t("compactNotFound"));
        } else {
          onToast("error", err instanceof Error ? err.message : String(err));
        }
        return false;
      } finally {
        compactingRef.current = false;
        setCompacting(false);
      }
    },
    [onToast, t],
  );

  const removeSession = useCallback(
    async (sessionId: string): Promise<boolean> => {
      try {
        await deleteSession(sessionId);
        dispatch({ type: "session_removed", sessionId });
        setDraftsByKey((prev) => {
          if (!(sessionId in prev)) return prev;
          const next = { ...prev };
          delete next[sessionId];
          return next;
        });
        return true;
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
        return false;
      }
    },
    [onToast],
  );

  const updateSession = useCallback(
    async (
      sessionId: string,
      input: UpdateSessionRequest,
    ): Promise<SessionSummary | null> => {
      try {
        const updated = await updateSessionApi(sessionId, input);
        dispatch({ type: "session_summary_updated", summary: updated });
        return updated;
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
        return null;
      }
    },
    [onToast],
  );

  const orderedSessions = state.sessionOrder
    .map((id) => state.sessions[id]?.summary)
    .filter((item): item is NonNullable<typeof item> => Boolean(item));

  return (
    <WorkspaceContext.Provider
      value={{
        state,
        orderedSessions,
        providers,
        presets,
        selectedProviderId,
        selectedModelId,
        selectedPresetId,
        loadingList,
        loadState,
        sending,
        stopping,
        compacting,
        settingsOpen,
        setSettingsOpen,
        getDraft,
        setDraft,
        selectModel,
        selectPreset,
        syncModelFromSession,
        loadSessionDetail,
        refreshProviders,
        sendMessage,
        regenerateMessage,
        dismissStoppedRun,
        stopSession,
        compactSession,
        removeSession,
        updateSession,
        onToast,
      }}
    >
      {children}
    </WorkspaceContext.Provider>
  );
}

export function useWorkspace(): WorkspaceContextValue {
  const ctx = useContext(WorkspaceContext);
  if (!ctx) {
    throw new Error("useWorkspace must be used inside WorkspaceProvider");
  }
  return ctx;
}
