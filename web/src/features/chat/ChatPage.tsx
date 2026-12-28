import { useCallback, useEffect, useReducer, useState } from "react";
import { listProviders } from "../../api/providers";
import {
  controlSession,
  createSession,
  deleteSession,
  getSession,
  listSessions,
  submitInbox,
} from "../../api/sessions";
import type { ProviderResponse, ResyncPayload } from "../../api/types";
import { AppShell } from "../../components/layout/AppShell";
import { useEventStream } from "../../hooks/useEventStream";
import { SessionSidebar } from "../sessions/SessionSidebar";
import { SettingsDialog } from "../settings/SettingsDialog";
import { ChatHeader } from "./ChatHeader";
import { chatReducer, initialChatState } from "./chatReducer";
import { Composer } from "./Composer";
import { MessageList } from "./MessageList";

interface ChatPageProps {
  theme: "light" | "dark";
  onToggleTheme: () => void;
}

export function ChatPage({ theme, onToggleTheme }: ChatPageProps) {
  const [state, dispatch] = useReducer(chatReducer, initialChatState);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [providers, setProviders] = useState<ProviderResponse[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [selectedModelId, setSelectedModelId] = useState("");
  const [loadingList, setLoadingList] = useState(true);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [streamEnabled, setStreamEnabled] = useState(false);
  const [streamKey, setStreamKey] = useState(0);
  const [streamStartSeq, setStreamStartSeq] = useState(0);

  const loadDetail = useCallback(async (id: string) => {
    setLoadingDetail(true);
    try {
      const record = await getSession(id);
      dispatch({ type: "session_loaded", record });
    } finally {
      setLoadingDetail(false);
    }
  }, []);

  const refreshProviders = useCallback(async () => {
    const providerList = await listProviders();
    setProviders(providerList.providers);
    const hasSelected = providerList.providers.some(
      (p) => p.id === selectedProviderId,
    );
    if (!hasSelected) {
      const first = providerList.providers[0];
      setSelectedProviderId(first?.id ?? "");
      setSelectedModelId(
        first?.default_model ?? first?.models.find((m) => m.enabled)?.id ?? "",
      );
    }
  }, [selectedProviderId]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const [sessionList, providerList] = await Promise.all([
          listSessions(),
          listProviders(),
        ]);
        if (cancelled) return;
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        setProviders(providerList.providers);
        const first = providerList.providers[0];
        if (first) {
          setSelectedProviderId(first.id);
          const defaultModel =
            first.default_model ??
            first.models.find((m) => m.enabled)?.id ??
            "";
          setSelectedModelId(defaultModel);
        }
        setStreamEnabled(true);
      } catch (err) {
        if (!cancelled) {
          dispatch({
            type: "error_set",
            error: err instanceof Error ? err.message : String(err),
          });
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
  }, []);

  const handleResync = useCallback(
    async (payload: ResyncPayload) => {
      dispatch({ type: "resync_reset", highWaterSeq: payload.high_water_seq });
      try {
        const sessionList = await listSessions();
        dispatch({ type: "sessions_loaded", sessions: sessionList });
        if (activeSessionId) {
          const record = await getSession(activeSessionId);
          dispatch({ type: "session_loaded", record });
        }
      } catch (err) {
        dispatch({
          type: "error_set",
          error: err instanceof Error ? err.message : String(err),
        });
      }
      setStreamStartSeq(payload.high_water_seq);
      setStreamKey((prev) => prev + 1);
    },
    [activeSessionId],
  );

  useEventStream({
    enabled: streamEnabled,
    connectionKey: streamKey,
    afterSeq: streamStartSeq,
    onStatusChange: (status) =>
      dispatch({ type: "connection_changed", status }),
    onSessionEvent: (envelope) => dispatch({ type: "durable_event", envelope }),
    onStreamDelta: (delta) => dispatch({ type: "stream_delta", delta }),
    onResync: (payload) => void handleResync(payload),
  });

  const handleSelectProvider = (providerId: string) => {
    setSelectedProviderId(providerId);
    const provider = providers.find((p) => p.id === providerId);
    const nextModel =
      provider?.default_model ??
      provider?.models.find((m) => m.enabled)?.id ??
      "";
    setSelectedModelId(nextModel);
  };

  const handleSelectSession = async (id: string) => {
    dispatch({ type: "error_set", error: null });
    setActiveSessionId(id);
    try {
      await loadDetail(id);
    } catch (err) {
      dispatch({
        type: "error_set",
        error: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleCreateSession = async (id: string, title?: string) => {
    dispatch({ type: "error_set", error: null });
    try {
      const created = await createSession({
        id,
        title,
        provider_id: selectedProviderId,
        model: selectedModelId,
      });
      setActiveSessionId(created.id);
      await loadDetail(created.id);
    } catch (err) {
      dispatch({
        type: "error_set",
        error: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleDeleteSession = async (id: string) => {
    dispatch({ type: "error_set", error: null });
    try {
      await deleteSession(id);
      dispatch({ type: "session_removed", sessionId: id });
      if (activeSessionId === id) {
        setActiveSessionId(null);
      }
    } catch (err) {
      dispatch({
        type: "error_set",
        error: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleSend = async (content: string) => {
    if (!activeSessionId) return;
    dispatch({ type: "error_set", error: null });
    setSending(true);
    try {
      await submitInbox(activeSessionId, { content });
    } catch (err) {
      dispatch({
        type: "error_set",
        error: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setSending(false);
    }
  };

  const handleStop = async () => {
    if (!activeSessionId) return;
    dispatch({ type: "error_set", error: null });
    setStopping(true);
    try {
      // Wait for durable turn_cancelled over SSE instead of faking cancellation on 202.
      await controlSession(activeSessionId, { action: "stop" });
    } catch (err) {
      dispatch({
        type: "error_set",
        error: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setStopping(false);
    }
  };

  const orderedSessions = state.sessionOrder
    .map((id) => state.sessions[id]?.summary)
    .filter((item): item is NonNullable<typeof item> => Boolean(item));
  const activeRecord = activeSessionId
    ? (state.sessions[activeSessionId] ?? null)
    : null;
  const activeStreams = Object.values(state.streams).filter(
    (stream) => stream.session_id === activeSessionId,
  );

  return (
    <AppShell
      sidebar={
        <SessionSidebar
          sessions={orderedSessions}
          activeSessionId={activeSessionId}
          providers={providers}
          selectedProviderId={selectedProviderId}
          selectedModelId={selectedModelId}
          loading={loadingList}
          theme={theme}
          onToggleTheme={onToggleTheme}
          onOpenSettings={() => setSettingsOpen(true)}
          onSelectProvider={handleSelectProvider}
          onSelectModel={setSelectedModelId}
          onSelectSession={(id) => void handleSelectSession(id)}
          onCreateSession={handleCreateSession}
          onDeleteSession={handleDeleteSession}
        />
      }
    >
      <ChatHeader
        session={activeRecord?.summary ?? null}
        connectionStatus={state.connectionStatus}
        lastDurableSeq={state.lastDurableSeq}
        onStop={() => void handleStop()}
        stopping={stopping}
      />
      {state.error && (
        <div className="border-b border-red-500/20 bg-red-500/10 px-5 py-2 text-xs text-red-700 dark:text-red-300">
          {state.error}
        </div>
      )}
      <MessageList
        messages={activeRecord?.messages ?? []}
        streams={activeStreams}
        hasSession={activeSessionId !== null}
        loading={loadingDetail}
      />
      <Composer
        disabled={
          activeSessionId === null ||
          activeRecord?.summary.status === "archived"
        }
        sending={sending}
        onSend={handleSend}
      />
      <SettingsDialog
        open={settingsOpen}
        providers={providers}
        onClose={() => setSettingsOpen(false)}
        onProvidersChanged={refreshProviders}
      />
    </AppShell>
  );
}
