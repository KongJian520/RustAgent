import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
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
  clearSessionTodos,
  compactSession as compactSessionApi,
  controlSession,
  createSession,
  deleteSession,
  deleteSessionFile,
  forkBranch as forkBranchApi,
  getSession,
  listSessions,
  pruneBranch as pruneBranchApi,
  regenerateSession,
  selectBranch as selectBranchApi,
  submitInbox,
  updateSession as updateSessionApi,
  uploadSessionFileWithProgress,
  withdrawQueuedMessage,
} from "../../api/sessions";
import {
  listSessionApprovals,
  resolveSessionApproval,
} from "../../api/toolPermissions";
import type {
  ApprovalDecision,
  ContextCompaction,
  PendingApproval,
  PresetInfo,
  PresetListResponse,
  ProviderResponse,
  SessionRecord,
  SessionSummary,
  StreamDeltaPayload,
  ToolInfo,
  UpdateSessionRequest,
  UploadedFileResponse,
} from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";
import { useEventStream } from "../../hooks/useEventStream";
import {
  chatReducer,
  hasDurableSeqGap,
  initialChatState,
  shouldNotifyTurnFailure,
  type ChatState,
} from "./chatReducer";
import {
  canAttemptReconnect,
  computeReconnectDelayMs,
  isParseErrorCircuitOpen,
} from "./streamRecovery";
import {
  createPendingAttachment,
  formatUploadedFilesPrompt,
  revokeAttachmentPreview,
  type PendingAttachment,
} from "./attachments";
import { loadStoredDrafts, saveStoredDrafts } from "./draftStorage";
import { resolveDefaultPresetId } from "./presets";
import {
  mergeRestoredDraft,
  type QueuedMessageItem,
} from "./MessageQueueBar";
import type { ReasoningEffortChoice } from "./ReasoningEffortSelector";
import { deriveSessionTitle } from "./sessionTitle";

export type SessionLoadState =
  | { status: "idle" }
  | { status: "loading"; sessionId: string }
  | { status: "ready"; sessionId: string }
  | { status: "not_found"; sessionId: string }
  | { status: "error"; sessionId: string; message: string };

export interface SessionListContextValue {
  orderedSessions: SessionSummary[];
  loadingList: boolean;
}

export interface WorkspaceConfigContextValue {
  providers: ProviderResponse[];
  presets: PresetInfo[];
  availableTools: ToolInfo[];
  selectedProviderId: string;
  selectedModelId: string;
  selectedPresetId: string;
  reasoningEffort: ReasoningEffortChoice;
  settingsOpen: boolean;
}

export interface ActiveChatContextValue {
  state: ChatState;
  loadState: SessionLoadState;
  sending: boolean;
  stopping: boolean;
  compacting: boolean;
  pendingApprovals: PendingApproval[];
  queuedMessages: QueuedMessageItem[];
}

export interface ComposerDraftContextValue {
  workspaceRootDraft: string;
  systemPromptOverrideDraft: string;
  getDraft: (sessionId: string | null) => string;
  getPendingFiles: (sessionId: string | null) => PendingAttachment[];
}

export interface WorkspaceActionsContextValue {
  setSettingsOpen: (open: boolean) => void;
  setDraft: (sessionId: string | null, value: string) => void;
  attachFiles: (sessionId: string | null, files: File[]) => void;
  removePendingFile: (sessionId: string | null, attachmentId: string) => void;
  retryPendingFile: (sessionId: string | null, attachmentId: string) => void;
  setWorkspaceRootDraft: (value: string) => void;
  setSystemPromptOverrideDraft: (value: string) => void;
  selectModel: (providerId: string, modelId: string) => void;
  selectPreset: (presetId: string) => void;
  setReasoningEffort: (effort: ReasoningEffortChoice) => void;
  syncModelFromSession: (sessionId: string) => void;
  loadSessionDetail: (sessionId: string) => Promise<SessionRecord | null>;
  refreshProviders: () => Promise<void>;
  refreshPresets: () => Promise<void>;
  sendMessage: (
    sessionId: string | null,
    content: string,
    files: PendingAttachment[],
    onSessionCreated: (createdId: string) => void,
  ) => Promise<void>;
  regenerateMessage: (sessionId: string, turnId?: string) => Promise<void>;
  editMessage: (
    sessionId: string,
    turnId: string,
    content: string,
  ) => Promise<void>;
  selectBranch: (sessionId: string, turnId: string) => Promise<void>;
  forkBranch: (sessionId: string, parentTurnId: string) => Promise<void>;
  pruneBranch: (sessionId: string, turnId: string) => Promise<void>;
  dismissStoppedRun: (sessionId: string) => void;
  stopSession: (sessionId: string) => Promise<void>;
  withdrawQueued: (sessionId: string, turnId: string) => Promise<void>;
  clearTodos: (sessionId: string) => Promise<void>;
  compactSession: (sessionId: string) => Promise<boolean>;
  removeSession: (sessionId: string) => Promise<boolean>;
  updateSession: (
    sessionId: string,
    input: UpdateSessionRequest,
  ) => Promise<SessionSummary | null>;
  resolveApproval: (
    sessionId: string,
    approvalId: string,
    decision: ApprovalDecision,
  ) => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

const WELCOME_DRAFT_KEY = "__welcome__";
const EMPTY_PENDING_FILES: PendingAttachment[] = [];

function draftKeyFor(sessionId: string | null): string {
  return sessionId ?? WELCOME_DRAFT_KEY;
}

function generateSessionId(): string {
  const ts = Date.now().toString(36);
  const rand = Math.random().toString(36).slice(2, 6);
  return `s-${ts}-${rand}`;
}

const SessionListContext = createContext<SessionListContextValue | null>(null);
const WorkspaceConfigContext =
  createContext<WorkspaceConfigContextValue | null>(null);
const ActiveChatContext = createContext<ActiveChatContextValue | null>(null);
const ComposerDraftContext = createContext<ComposerDraftContextValue | null>(
  null,
);
const WorkspaceActionsContext =
  createContext<WorkspaceActionsContextValue | null>(null);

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
  const [availableTools, setAvailableTools] = useState<ToolInfo[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [selectedModelId, setSelectedModelId] = useState("");
  const [selectedPresetId, setSelectedPresetId] = useState("");
  const [loadingList, setLoadingList] = useState(true);
  const [loadState, setLoadState] = useState<SessionLoadState>({
    status: "idle",
  });
  const [draftsByKey, setDraftsByKey] = useState<Record<string, string>>(
    () => loadStoredDrafts(),
  );
  const draftsRef = useRef(draftsByKey);
  draftsRef.current = draftsByKey;

  useEffect(() => {
    const timer = window.setTimeout(() => {
      saveStoredDrafts(draftsByKey);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [draftsByKey]);

  useEffect(() => {
    const handleBeforeUnload = () => saveStoredDrafts(draftsRef.current);
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  }, []);
  const [pendingFilesByKey, setPendingFilesByKey] = useState<
    Record<string, PendingAttachment[]>
  >({});
  const [workspaceRootDraft, setWorkspaceRootDraft] = useState("");
  const [systemPromptOverrideDraft, setSystemPromptOverrideDraft] =
    useState("");
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [pendingApprovals, setPendingApprovals] = useState<PendingApproval[]>(
    [],
  );
  const [queuedBySession, setQueuedBySession] = useState<
    Record<string, QueuedMessageItem[]>
  >({});
  const queuedBySessionRef = useRef(queuedBySession);
  queuedBySessionRef.current = queuedBySession;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [reasoningEffort, setReasoningEffortState] =
    useState<ReasoningEffortChoice>(() => {
      try {
        const stored = window.localStorage.getItem("harness-reasoning-effort");
        if (
          stored === "default" ||
          stored === "none" ||
          stored === "minimal" ||
          stored === "low" ||
          stored === "medium" ||
          stored === "high" ||
          stored === "xhigh" ||
          stored === "max"
        ) {
          return stored;
        }
      } catch {
        // Ignore storage errors.
      }
      return "default";
    });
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
  const pendingFilesRef = useRef(pendingFilesByKey);
  pendingFilesRef.current = pendingFilesByKey;
  const uploadControllersRef = useRef<Map<string, AbortController>>(new Map());
  const presetsRef = useRef(presets);
  presetsRef.current = presets;
  const selectedProviderIdRef = useRef(selectedProviderId);
  selectedProviderIdRef.current = selectedProviderId;
  const selectedModelIdRef = useRef(selectedModelId);
  selectedModelIdRef.current = selectedModelId;
  const selectedPresetIdRef = useRef(selectedPresetId);
  selectedPresetIdRef.current = selectedPresetId;
  const reasoningEffortRef = useRef(reasoningEffort);
  reasoningEffortRef.current = reasoningEffort;
  const workspaceRootDraftRef = useRef(workspaceRootDraft);
  workspaceRootDraftRef.current = workspaceRootDraft;
  const systemPromptOverrideDraftRef = useRef(systemPromptOverrideDraft);
  systemPromptOverrideDraftRef.current = systemPromptOverrideDraft;

  // Coalesce bursty SSE stream_delta frames into at most one reducer commit
  // per animation frame; flush synchronously before any durable event or resync
  // so causal ordering is strictly preserved.
  const pendingDeltasRef = useRef<StreamDeltaPayload[]>([]);
  const deltaRafRef = useRef<number | null>(null);
  const resyncInFlightRef = useRef<Set<string>>(new Set());
  const reconnectAttemptsRef = useRef(0);
  const reconnectTimerRef = useRef<number | null>(null);
  const parseErrorStreakRef = useRef(0);

  const clearReconnectTimer = useCallback(() => {
    if (reconnectTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
  }, []);

  const flushPendingDeltas = useCallback(() => {
    if (deltaRafRef.current !== null && typeof window !== "undefined") {
      window.cancelAnimationFrame(deltaRafRef.current);
      deltaRafRef.current = null;
    }
    const batch = pendingDeltasRef.current;
    if (batch.length === 0) return;
    pendingDeltasRef.current = [];
    if (batch.length === 1) {
      dispatch({ type: "stream_delta", delta: batch[0] });
    } else {
      dispatch({ type: "stream_delta_batch", deltas: batch });
    }
  }, []);

  const enqueueStreamDelta = useCallback(
    (delta: StreamDeltaPayload) => {
      pendingDeltasRef.current.push(delta);
      if (
        typeof window === "undefined" ||
        typeof window.requestAnimationFrame !== "function"
      ) {
        flushPendingDeltas();
        return;
      }
      if (deltaRafRef.current === null) {
        deltaRafRef.current = window.requestAnimationFrame(() => {
          deltaRafRef.current = null;
          flushPendingDeltas();
        });
      }
    },
    [flushPendingDeltas],
  );

  useEffect(() => {
    return () => {
      if (deltaRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(deltaRafRef.current);
        deltaRafRef.current = null;
      }
      clearReconnectTimer();
      pendingDeltasRef.current = [];
    };
  }, [clearReconnectTimer]);

  const setReasoningEffort = useCallback((effort: ReasoningEffortChoice) => {
    setReasoningEffortState(effort);
    try {
      window.localStorage.setItem("harness-reasoning-effort", effort);
    } catch {
      // Ignore storage errors.
    }
  }, []);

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

  const getPendingFiles = useCallback(
    (sessionId: string | null) =>
      pendingFilesByKey[draftKeyFor(sessionId)] ?? EMPTY_PENDING_FILES,
    [pendingFilesByKey],
  );

  const updatePendingFile = useCallback(
    (
      key: string,
      attachmentId: string,
      updater: (item: PendingAttachment) => PendingAttachment,
    ) => {
      setPendingFilesByKey((prev) => {
        const current = prev[key];
        if (!current) return prev;
        let changed = false;
        const next = current.map((item) => {
          if (item.id !== attachmentId) return item;
          changed = true;
          return updater(item);
        });
        return changed ? { ...prev, [key]: next } : prev;
      });
    },
    [],
  );

  const startUploadForAttachment = useCallback(
    async (
      sessionId: string,
      attachment: PendingAttachment,
    ): Promise<UploadedFileResponse | null> => {
      const key = draftKeyFor(sessionId);
      uploadControllersRef.current.get(attachment.id)?.abort();
      const controller = new AbortController();
      uploadControllersRef.current.set(attachment.id, controller);

      updatePendingFile(key, attachment.id, (item) => ({
        ...item,
        status: "uploading",
        progress: 0,
        error: undefined,
      }));

      try {
        const uploaded = await uploadSessionFileWithProgress(
          sessionId,
          attachment.file,
          {
            signal: controller.signal,
            onProgress: ({ percent }) => {
              updatePendingFile(key, attachment.id, (item) =>
                item.status === "uploading" && item.progress !== percent
                  ? { ...item, progress: percent }
                  : item,
              );
            },
          },
        );
        updatePendingFile(key, attachment.id, (item) => ({
          ...item,
          status: "uploaded",
          progress: 100,
          uploaded,
          error: undefined,
        }));
        return uploaded;
      } catch (err) {
        if (err instanceof DOMException && err.name === "AbortError") {
          return null;
        }
        const message = err instanceof Error ? err.message : String(err);
        updatePendingFile(key, attachment.id, (item) => ({
          ...item,
          status: "error",
          error: message,
        }));
        onToast("error", `${attachment.name}: ${message}`);
        return null;
      } finally {
        if (uploadControllersRef.current.get(attachment.id) === controller) {
          uploadControllersRef.current.delete(attachment.id);
        }
      }
    },
    [onToast, updatePendingFile],
  );

  const attachFiles = useCallback(
    (sessionId: string | null, files: File[]) => {
      if (files.length === 0) return;
      const key = draftKeyFor(sessionId);
      const initialStatus = sessionId ? "uploading" : "queued";
      const additions = files.map((file) =>
        createPendingAttachment(file, initialStatus),
      );
      setPendingFilesByKey((prev) => {
        const current = prev[key] ?? EMPTY_PENDING_FILES;
        return { ...prev, [key]: [...current, ...additions] };
      });
      if (sessionId) {
        for (const item of additions) {
          void startUploadForAttachment(sessionId, item);
        }
      }
    },
    [startUploadForAttachment],
  );

  const retryPendingFile = useCallback(
    (sessionId: string | null, attachmentId: string) => {
      if (!sessionId) return;
      const key = draftKeyFor(sessionId);
      const current = pendingFilesRef.current[key];
      const target = current?.find((item) => item.id === attachmentId);
      if (!target) return;
      void startUploadForAttachment(sessionId, target);
    },
    [startUploadForAttachment],
  );

  const removePendingFile = useCallback(
    (sessionId: string | null, attachmentId: string) => {
      const controller = uploadControllersRef.current.get(attachmentId);
      if (controller) {
        controller.abort();
        uploadControllersRef.current.delete(attachmentId);
      }
      const key = draftKeyFor(sessionId);
      const existing = pendingFilesRef.current[key]?.find(
        (item) => item.id === attachmentId,
      );
      setPendingFilesByKey((prev) => {
        const current = prev[key];
        if (!current) return prev;
        const removed = current.find((item) => item.id === attachmentId);
        if (!removed) return prev;
        revokeAttachmentPreview(removed);
        return {
          ...prev,
          [key]: current.filter((item) => item.id !== attachmentId),
        };
      });
      if (sessionId && existing?.uploaded) {
        void deleteSessionFile(sessionId, existing.uploaded.name).catch(() => {
          // Best-effort workspace cleanup; file may already be gone.
        });
      }
    },
    [],
  );

  const loadSessionDetail = useCallback(
    async (
      sessionId: string,
      options?: { anchorStream?: boolean; silent?: boolean },
    ): Promise<SessionRecord | null> => {
      detailAbortRef.current?.abort();
      const controller = new AbortController();
      detailAbortRef.current = controller;
      if (!options?.silent) {
        setLoadState({ status: "loading", sessionId });
      }
      try {
        const record = await getSession(sessionId, controller.signal);
        if (controller.signal.aborted) return null;
        dispatch({ type: "session_loaded", record });
        setSelectedProviderId(record.summary.provider_id);
        setSelectedModelId(record.summary.model);
        if (!options?.silent) {
          setLoadState({ status: "ready", sessionId });
        }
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
    clearReconnectTimer();
    reconnectAttemptsRef.current = 0;
    parseErrorStreakRef.current = 0;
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
  }, [activeSessionId, clearReconnectTimer, loadSessionDetail]);

  const refreshProviders = useCallback(async () => {
    const providerList = await listProviders();
    setProviders(providerList.providers);
    const current = providerList.providers.find(
      (p) => p.id === selectedProviderIdRef.current,
    );
    const modelStillValid = Boolean(
      current?.models.some(
        (m) => m.enabled && m.id === selectedModelIdRef.current,
      ),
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
  }, []);

  /**
   * Reloads the preset catalogue after preset-editor mutations, keeping the
   * current selection when it still exists and falling back to the default.
   */
  const refreshPresets = useCallback(async () => {
    try {
      const presetList = await listPresets();
      setPresets(presetList.presets);
      setAvailableTools(presetList.available_tools ?? []);
      setSelectedPresetId((prev) =>
        presetList.presets.some((preset) => preset.id === prev)
          ? prev
          : resolveDefaultPresetId(presetList.presets),
      );
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    }
  }, [onToast]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const initialId = activeSessionIdRef.current;
        const [sessionList, providerList, presetList] = await Promise.all([
          listSessions(),
          listProviders(),
          listPresets().catch(
            () =>
              ({
                presets: [],
                available_tools: [],
              }) as PresetListResponse,
          ),
        ]);
        if (cancelled) return;
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        setProviders(providerList.providers);
        setPresets(presetList.presets);
        setAvailableTools(presetList.available_tools ?? []);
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
      flushPendingDeltas();
      if (activeSessionIdRef.current !== sessionId) return;
      if (resyncInFlightRef.current.has(sessionId)) return;
      resyncInFlightRef.current.add(sessionId);
      let reloaded: SessionRecord | null = null;
      try {
        const sessionList = await listSessions();
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        if (activeSessionIdRef.current !== sessionId) return;
        reloaded = await loadSessionDetail(sessionId, { anchorStream: false });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        resyncInFlightRef.current.delete(sessionId);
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
    [flushPendingDeltas, loadSessionDetail, onToast],
  );

  const handleStreamClosed = useCallback(
    (sessionId: string) => {
      if (activeSessionIdRef.current !== sessionId) return;
      clearReconnectTimer();
      const attempt = reconnectAttemptsRef.current;
      if (!canAttemptReconnect(attempt)) {
        dispatch({ type: "connection_changed", status: "disconnected" });
        onToast("error", t("streamDisconnected"));
        return;
      }
      reconnectAttemptsRef.current = attempt + 1;
      dispatch({ type: "connection_changed", status: "reconnecting" });
      const delayMs = computeReconnectDelayMs(attempt);
      reconnectTimerRef.current = window.setTimeout(() => {
        reconnectTimerRef.current = null;
        void handleResync(sessionId, 0);
      }, delayMs);
    },
    [clearReconnectTimer, handleResync, onToast, t],
  );

  const handleStreamParseError = useCallback(
    (sessionId: string) => {
      if (activeSessionIdRef.current !== sessionId) return;
      parseErrorStreakRef.current += 1;
      if (isParseErrorCircuitOpen(parseErrorStreakRef.current)) {
        clearReconnectTimer();
        setStreamAnchor(null);
        dispatch({ type: "connection_changed", status: "disconnected" });
        onToast("error", t("streamParseCircuitOpen"));
        return;
      }
      void handleResync(sessionId, 0);
    },
    [clearReconnectTimer, handleResync, onToast, t],
  );

  const activeStreamAnchor =
    activeSessionId && streamAnchor?.sessionId === activeSessionId
      ? streamAnchor
      : null;

  useEventStream({
    sessionId: activeStreamAnchor?.sessionId ?? null,
    connectionKey: streamKey,
    afterSeq: activeStreamAnchor?.afterSeq ?? null,
    onStatusChange: (status) => {
      if (status === "open") {
        clearReconnectTimer();
        reconnectAttemptsRef.current = 0;
        parseErrorStreakRef.current = 0;
      }
      dispatch({ type: "connection_changed", status });
    },
    onClosed: handleStreamClosed,
    onSessionEvent: (envelope) => {
      flushPendingDeltas();
      parseErrorStreakRef.current = 0;
      if (hasDurableSeqGap(stateRef.current, envelope)) {
        void handleResync(envelope.session_id, envelope.seq);
        return;
      }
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
      if (envelope.event.type === "turn_started") {
        const startedTurnId = envelope.event.turn_id;
        setQueuedBySession((prev) => {
          const list = prev[envelope.session_id];
          if (!list || list.length === 0) return prev;
          const next = list.filter((item) => item.turnId !== startedTurnId);
          if (next.length === list.length) return prev;
          return { ...prev, [envelope.session_id]: next };
        });
      }
      if (
        envelope.session_id === activeSessionIdRef.current &&
        (envelope.event.type === "branch_selected" ||
          envelope.event.type === "branch_pruned" ||
          envelope.event.type === "branch_prepared")
      ) {
        void loadSessionDetail(envelope.session_id, {
          anchorStream: false,
          silent: true,
        });
      }
      if (errorToast) {
        onToast("error", errorToast);
      }
    },
    onStreamDelta: enqueueStreamDelta,
    onApprovalRequested: (approval) => {
      if (approval.session_id !== activeSessionIdRef.current) return;
      setPendingApprovals((prev) =>
        prev.some((item) => item.approval_id === approval.approval_id)
          ? prev
          : [...prev, approval],
      );
    },
    onApprovalResolved: (payload) => {
      if (payload.session_id !== activeSessionIdRef.current) return;
      setPendingApprovals((prev) =>
        prev.filter((item) => item.approval_id !== payload.approval_id),
      );
    },
    onResync: (sessionId, payload) =>
      void handleResync(sessionId, payload.high_water_seq),
    onParseError: (sessionId) => handleStreamParseError(sessionId),
  });

  useEffect(() => {
    if (!activeSessionId) {
      setPendingApprovals([]);
      return;
    }
    const controller = new AbortController();
    void listSessionApprovals(activeSessionId, controller.signal)
      .then((res) => setPendingApprovals(res.approvals))
      .catch(() => undefined);
    return () => controller.abort();
  }, [activeSessionId]);

  const resolveApproval = useCallback(
    async (
      sessionId: string,
      approvalId: string,
      decision: ApprovalDecision,
    ) => {
      try {
        await resolveSessionApproval(sessionId, approvalId, decision);
        setPendingApprovals((prev) =>
          prev.filter((item) => item.approval_id !== approvalId),
        );
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
  );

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

  const selectPreset = useCallback((presetId: string) => {
    if (presetsRef.current.some((preset) => preset.id === presetId)) {
      setSelectedPresetId(presetId);
    }
  }, []);

  const syncModelFromSession = useCallback((sessionId: string) => {
    const existing = stateRef.current.sessions[sessionId]?.summary;
    if (existing) {
      setSelectedProviderId(existing.provider_id);
      setSelectedModelId(existing.model);
    }
  }, []);

  const sendMessage = useCallback(
    async (
      sessionId: string | null,
      content: string,
      files: PendingAttachment[],
      onSessionCreated: (createdId: string) => void,
    ) => {
      if (sendingRef.current) return;
      const providerId = selectedProviderIdRef.current;
      const modelId = selectedModelIdRef.current;
      if (!providerId || !modelId) {
        setSettingsOpen(true);
        return;
      }
      if (content.trim().length === 0 && files.length === 0) return;

      sendingRef.current = true;
      setSending(true);
      let targetSessionId = sessionId;
      let createdNewSession = false;

      try {
        if (!targetSessionId) {
          const workspaceRoot = workspaceRootDraftRef.current.trim();
          const promptOverride = systemPromptOverrideDraftRef.current.trim();
          const titleInputs = files.map((item) => ({ name: item.name }));
          const created = await createSession({
            id: generateSessionId(),
            title: deriveSessionTitle(
              content,
              titleInputs,
              t("fileTitleFallback"),
            ),
            provider_id: providerId,
            model: modelId,
            preset_id: selectedPresetIdRef.current || undefined,
            workspace_root: workspaceRoot || undefined,
            system_prompt_override: promptOverride || undefined,
          });
          targetSessionId = created.id;
          createdNewSession = true;
          // Creation persisted both setup fields; reset the welcome drafts.
          setWorkspaceRootDraft("");
          setSystemPromptOverrideDraft("");
          // Move the pending draft and files to the new session before
          // navigating so they are preserved if upload or submitInbox fails.
          setDraftsByKey((prev) => ({
            ...prev,
            [WELCOME_DRAFT_KEY]: "",
            [created.id]: content,
          }));
          setPendingFilesByKey((prev) => ({
            ...prev,
            [WELCOME_DRAFT_KEY]: EMPTY_PENDING_FILES,
            [created.id]: prev[WELCOME_DRAFT_KEY] ?? EMPTY_PENDING_FILES,
          }));
          onSessionCreated(created.id);
        }

        const resolvedSessionId = targetSessionId;
        let finalContent = content;
        if (files.length > 0) {
          const uploadedResults = await Promise.all(
            files.map(async (item) => {
              if (item.status === "uploaded" && item.uploaded) {
                return item.uploaded;
              }
              return startUploadForAttachment(resolvedSessionId, item);
            }),
          );
          if (uploadedResults.some((result) => result === null)) {
            return;
          }
          finalContent = formatUploadedFilesPrompt(
            uploadedResults.filter(
              (result): result is UploadedFileResponse => result !== null,
            ),
            content,
          );
        }

        const effort = reasoningEffortRef.current;
        const wasRunning =
          stateRef.current.sessions[targetSessionId]?.summary.turn_status ===
          "running";
        const submitted = await submitInbox(targetSessionId, {
          content: finalContent,
          provider_id: providerId,
          model: modelId,
          ...(effort !== "default" ? { reasoning_effort: effort } : {}),
        });
        if (wasRunning && submitted.turn_id) {
          const queuedSessionId = targetSessionId;
          const preview =
            content.trim() ||
            files
              .map((file) => file.name)
              .filter(Boolean)
              .join(", ") ||
            t("queuedMessageFallback");
          setQueuedBySession((prev) => ({
            ...prev,
            [queuedSessionId]: [
              ...(prev[queuedSessionId] ?? []),
              { turnId: submitted.turn_id, content, preview },
            ],
          }));
        }

        // Clear draft and revoke pending attachment previews only after success.
        setDraftsByKey((prev) => ({
          ...prev,
          [draftKeyFor(targetSessionId)]: "",
        }));
        setPendingFilesByKey((prev) => {
          const key = draftKeyFor(targetSessionId);
          const current = prev[key];
          if (!current) return prev;
          for (const item of current) {
            revokeAttachmentPreview(item);
          }
          return { ...prev, [key]: EMPTY_PENDING_FILES };
        });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
        if (!createdNewSession) {
          // Preserve draft in current session/welcome on failure. Pending
          // files were never removed, so they also persist.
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
    [onToast, startUploadForAttachment, t],
  );

  const stopSession = useCallback(
    async (sessionId: string) => {
      setStopping(true);
      try {
        const res = await controlSession(sessionId, { action: "stop" });
        const withdrawnSet = new Set(res.withdrawn_turn_ids);
        if (withdrawnSet.size > 0) {
          const currentQueue = queuedBySessionRef.current[sessionId] ?? [];
          const restoredTexts = currentQueue
            .filter((item) => withdrawnSet.has(item.turnId))
            .map((item) => item.content);
          setQueuedBySession((prev) => {
            const existing = prev[sessionId];
            if (!existing) return prev;
            const remaining = existing.filter(
              (item) => !withdrawnSet.has(item.turnId),
            );
            return remaining.length === existing.length
              ? prev
              : { ...prev, [sessionId]: remaining };
          });
          if (restoredTexts.some((text) => text.trim().length > 0)) {
            const key = draftKeyFor(sessionId);
            setDraftsByKey((prev) => ({
              ...prev,
              [key]: mergeRestoredDraft(prev[key] ?? "", restoredTexts),
            }));
            onToast(
              "info",
              t("queuedRestoredToInput", { count: restoredTexts.length }),
            );
          }
        }
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        setStopping(false);
      }
    },
    [onToast, t],
  );

  const withdrawQueued = useCallback(
    async (sessionId: string, turnId: string) => {
      const target = (queuedBySessionRef.current[sessionId] ?? []).find(
        (item) => item.turnId === turnId,
      );
      try {
        const res = await withdrawQueuedMessage(sessionId, turnId);
        setQueuedBySession((prev) => {
          const existing = prev[sessionId];
          if (!existing) return prev;
          const remaining = existing.filter((item) => item.turnId !== turnId);
          return remaining.length === existing.length
            ? prev
            : { ...prev, [sessionId]: remaining };
        });
        if (res.withdrawn && target && target.content.trim().length > 0) {
          const key = draftKeyFor(sessionId);
          setDraftsByKey((prev) => ({
            ...prev,
            [key]: mergeRestoredDraft(prev[key] ?? "", [target.content]),
          }));
        }
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
  );

  const clearTodos = useCallback(
    async (sessionId: string) => {
      try {
        const cleared = await clearSessionTodos(sessionId);
        dispatch({ type: "todos_updated", sessionId, todos: cleared });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
  );

  const regenerateMessage = useCallback(
    async (sessionId: string, turnId?: string) => {
      if (sendingRef.current) return;
      sendingRef.current = true;
      setSending(true);
      try {
        const effort = reasoningEffortRef.current;
        await regenerateSession(sessionId, {
          turnId,
          ...(effort !== "default" ? { reasoningEffort: effort } : {}),
        });
        // The branch_prepared/new turn arrives over SSE; clear any legacy
        // stopped-run fallback as soon as the backend accepts the request.
        dispatch({ type: "dismiss_stopped_run", sessionId });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [onToast],
  );

  const editMessage = useCallback(
    async (sessionId: string, turnId: string, content: string) => {
      const trimmed = content.trim();
      if (!trimmed || sendingRef.current) return;
      sendingRef.current = true;
      setSending(true);
      try {
        const effort = reasoningEffortRef.current;
        await regenerateSession(sessionId, {
          turnId,
          content: trimmed,
          ...(effort !== "default" ? { reasoningEffort: effort } : {}),
        });
        dispatch({ type: "dismiss_stopped_run", sessionId });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [onToast],
  );

  const selectBranch = useCallback(
    async (sessionId: string, turnId: string) => {
      if (sendingRef.current) return;
      try {
        const updated = await selectBranchApi(sessionId, turnId);
        dispatch({ type: "session_loaded", record: updated });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
  );

  const forkBranch = useCallback(
    async (sessionId: string, parentTurnId: string) => {
      if (sendingRef.current) return;
      try {
        const updated = await forkBranchApi(sessionId, parentTurnId);
        dispatch({ type: "session_loaded", record: updated });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
  );

  const pruneBranch = useCallback(
    async (sessionId: string, turnId: string) => {
      if (sendingRef.current) return;
      try {
        const updated = await pruneBranchApi(sessionId, turnId);
        dispatch({ type: "session_loaded", record: updated });
      } catch (err) {
        onToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [onToast],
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
        setPendingFilesByKey((prev) => {
          const current = prev[sessionId];
          if (!current) return prev;
          for (const item of current) {
            uploadControllersRef.current.get(item.id)?.abort();
            uploadControllersRef.current.delete(item.id);
            revokeAttachmentPreview(item);
          }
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

  const orderedSessions = useMemo(
    () =>
      state.sessionOrder
        .map((id) => state.sessions[id]?.summary)
        .filter((item): item is NonNullable<typeof item> => Boolean(item)),
    [state.sessionOrder, state.sessions],
  );

  const sessionListValue = useMemo<SessionListContextValue>(
    () => ({
      orderedSessions,
      loadingList,
    }),
    [orderedSessions, loadingList],
  );

  const configValue = useMemo<WorkspaceConfigContextValue>(
    () => ({
      providers,
      presets,
      availableTools,
      selectedProviderId,
      selectedModelId,
      selectedPresetId,
      reasoningEffort,
      settingsOpen,
    }),
    [
      providers,
      presets,
      availableTools,
      selectedProviderId,
      selectedModelId,
      selectedPresetId,
      reasoningEffort,
      settingsOpen,
    ],
  );

  const activeQueuedMessages = useMemo(
    () => (activeSessionId ? (queuedBySession[activeSessionId] ?? []) : []),
    [activeSessionId, queuedBySession],
  );

  const activeChatValue = useMemo<ActiveChatContextValue>(
    () => ({
      state,
      loadState,
      sending,
      stopping,
      compacting,
      pendingApprovals,
      queuedMessages: activeQueuedMessages,
    }),
    [
      state,
      loadState,
      sending,
      stopping,
      compacting,
      pendingApprovals,
      activeQueuedMessages,
    ],
  );

  const composerDraftValue = useMemo<ComposerDraftContextValue>(
    () => ({
      workspaceRootDraft,
      systemPromptOverrideDraft,
      getDraft,
      getPendingFiles,
    }),
    [
      workspaceRootDraft,
      systemPromptOverrideDraft,
      getDraft,
      getPendingFiles,
    ],
  );

  const actionsValue = useMemo<WorkspaceActionsContextValue>(
    () => ({
      setSettingsOpen,
      setDraft,
      attachFiles,
      removePendingFile,
      retryPendingFile,
      setWorkspaceRootDraft,
      setSystemPromptOverrideDraft,
      selectModel,
      selectPreset,
      setReasoningEffort,
      syncModelFromSession,
      loadSessionDetail,
      refreshProviders,
      refreshPresets,
      sendMessage,
      regenerateMessage,
      editMessage,
      selectBranch,
      forkBranch,
      pruneBranch,
      dismissStoppedRun,
      stopSession,
      withdrawQueued,
      clearTodos,
      compactSession,
      removeSession,
      updateSession,
      resolveApproval,
      onToast,
    }),
    [
      setDraft,
      attachFiles,
      removePendingFile,
      retryPendingFile,
      selectModel,
      selectPreset,
      setReasoningEffort,
      syncModelFromSession,
      loadSessionDetail,
      refreshProviders,
      refreshPresets,
      sendMessage,
      regenerateMessage,
      editMessage,
      selectBranch,
      forkBranch,
      pruneBranch,
      dismissStoppedRun,
      stopSession,
      withdrawQueued,
      clearTodos,
      compactSession,
      removeSession,
      updateSession,
      resolveApproval,
      onToast,
    ],
  );

  return (
    <WorkspaceActionsContext.Provider value={actionsValue}>
      <WorkspaceConfigContext.Provider value={configValue}>
        <SessionListContext.Provider value={sessionListValue}>
          <ActiveChatContext.Provider value={activeChatValue}>
            <ComposerDraftContext.Provider value={composerDraftValue}>
              {children}
            </ComposerDraftContext.Provider>
          </ActiveChatContext.Provider>
        </SessionListContext.Provider>
      </WorkspaceConfigContext.Provider>
    </WorkspaceActionsContext.Provider>
  );
}

export function useSessionList(): SessionListContextValue {
  const ctx = useContext(SessionListContext);
  if (!ctx) {
    throw new Error("useSessionList must be used inside WorkspaceProvider");
  }
  return ctx;
}

export function useWorkspaceConfig(): WorkspaceConfigContextValue {
  const ctx = useContext(WorkspaceConfigContext);
  if (!ctx) {
    throw new Error("useWorkspaceConfig must be used inside WorkspaceProvider");
  }
  return ctx;
}

export function useActiveChat(): ActiveChatContextValue {
  const ctx = useContext(ActiveChatContext);
  if (!ctx) {
    throw new Error("useActiveChat must be used inside WorkspaceProvider");
  }
  return ctx;
}

export function useComposerDraft(): ComposerDraftContextValue {
  const ctx = useContext(ComposerDraftContext);
  if (!ctx) {
    throw new Error("useComposerDraft must be used inside WorkspaceProvider");
  }
  return ctx;
}

export function useWorkspaceActions(): WorkspaceActionsContextValue {
  const ctx = useContext(WorkspaceActionsContext);
  if (!ctx) {
    throw new Error(
      "useWorkspaceActions must be used inside WorkspaceProvider",
    );
  }
  return ctx;
}
