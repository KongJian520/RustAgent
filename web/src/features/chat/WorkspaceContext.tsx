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
} from "../../api/sessions";
import type {
  ContextCompaction,
  PresetInfo,
  PresetListResponse,
  ProviderResponse,
  ResyncPayload,
  SessionSummary,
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
  loadSessionDetail: (sessionId: string) => Promise<void>;
  refreshProviders: () => Promise<void>;
  sendMessage: (
    sessionId: string | null,
    content: string,
    onSessionCreated: (createdId: string) => void,
  ) => Promise<void>;
  stopSession: (sessionId: string) => Promise<void>;
  compactSession: (sessionId: string) => Promise<boolean>;
  removeSession: (sessionId: string) => Promise<boolean>;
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
  const [streamEnabled, setStreamEnabled] = useState(false);
  const [streamKey, setStreamKey] = useState(0);
  const [streamStartSeq, setStreamStartSeq] = useState(0);

  const sendingRef = useRef(false);
  const compactingRef = useRef(false);
  const detailAbortRef = useRef<AbortController | null>(null);
  const activeSessionIdRef = useRef<string | null>(activeSessionId);
  activeSessionIdRef.current = activeSessionId;
  const stateRef = useRef<ChatState>(state);
  stateRef.current = state;
  const replayFloorSeqRef = useRef<number>(0);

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
    async (sessionId: string) => {
      detailAbortRef.current?.abort();
      const controller = new AbortController();
      detailAbortRef.current = controller;
      setLoadState({ status: "loading", sessionId });
      try {
        const record = await getSession(sessionId, controller.signal);
        if (controller.signal.aborted) return;
        dispatch({ type: "session_loaded", record });
        setSelectedProviderId(record.summary.provider_id);
        setSelectedModelId(record.summary.model);
        setLoadState({ status: "ready", sessionId });
      } catch (err) {
        if (controller.signal.aborted) return;
        if (err instanceof ApiError && err.status === 404) {
          setLoadState({ status: "not_found", sessionId });
          return;
        }
        const message = err instanceof Error ? err.message : String(err);
        setLoadState({ status: "error", sessionId, message });
        onToast("error", message);
      }
    },
    [onToast],
  );

  // Sync URL sessionId -> load detail / abort stale request
  useEffect(() => {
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
        // Anchor initial SSE cursor to the loaded session snapshot when deep-linking
        // so historical events for the active session are not replayed on refresh.
        if (initialId) {
          try {
            const record = await getSession(initialId);
            if (!cancelled) {
              dispatch({ type: "session_loaded", record });
              setSelectedProviderId(record.summary.provider_id);
              setSelectedModelId(record.summary.model);
              setLoadState({ status: "ready", sessionId: initialId });
              replayFloorSeqRef.current = record.last_seq;
              setStreamStartSeq(record.last_seq);
            }
          } catch (err) {
            if (!cancelled && err instanceof ApiError && err.status === 404) {
              setLoadState({ status: "not_found", sessionId: initialId });
            }
          }
        }
        if (!cancelled) {
          setStreamEnabled(true);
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
    async (payload: ResyncPayload) => {
      replayFloorSeqRef.current = Math.max(
        replayFloorSeqRef.current,
        payload.high_water_seq,
      );
      dispatch({ type: "resync_reset", highWaterSeq: payload.high_water_seq });
      try {
        const sessionList = await listSessions();
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        const currentId = activeSessionIdRef.current;
        if (currentId) {
          await loadSessionDetail(currentId);
        }
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
      setStreamStartSeq(payload.high_water_seq);
      setStreamKey((prev) => prev + 1);
    },
    [loadSessionDetail, onToast],
  );

  useEventStream({
    enabled: streamEnabled,
    connectionKey: streamKey,
    afterSeq: streamStartSeq,
    onStatusChange: (status) =>
      dispatch({ type: "connection_changed", status }),
    onSessionEvent: (envelope) => {
      const errorToast = shouldNotifyTurnFailure(
        envelope,
        activeSessionIdRef.current,
        stateRef.current,
        replayFloorSeqRef.current,
      );
      dispatch({ type: "durable_event", envelope });
      if (errorToast) {
        onToast("error", errorToast);
      }
    },
    onStreamDelta: (delta) => dispatch({ type: "stream_delta", delta }),
    onResync: (payload) => void handleResync(payload),
  });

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
        stopSession,
        compactSession,
        removeSession,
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
