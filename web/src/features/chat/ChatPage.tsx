import { useCallback, useEffect, useState } from "react";
import { listProviders } from "../../api/providers";
import {
  controlSession,
  createSession,
  deleteSession,
  getSession,
  listSessions,
  submitInbox,
} from "../../api/sessions";
import type {
  ProviderResponse,
  SessionRecord,
  SessionSummary,
} from "../../api/types";
import { AppShell } from "../../components/layout/AppShell";
import { SessionSidebar } from "../sessions/SessionSidebar";
import { SettingsDialog } from "../settings/SettingsDialog";
import { ChatHeader } from "./ChatHeader";
import { Composer } from "./Composer";
import { MessageList } from "./MessageList";

interface ChatPageProps {
  theme: "light" | "dark";
  onToggleTheme: () => void;
}

export function ChatPage({ theme, onToggleTheme }: ChatPageProps) {
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [activeRecord, setActiveRecord] = useState<SessionRecord | null>(null);
  const [providers, setProviders] = useState<ProviderResponse[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [selectedModelId, setSelectedModelId] = useState("");
  const [loadingList, setLoadingList] = useState(true);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refreshSessions = useCallback(async () => {
    const list = await listSessions();
    setSessions(list);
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

  const loadDetail = useCallback(async (id: string) => {
    setLoadingDetail(true);
    try {
      const record = await getSession(id);
      setActiveRecord(record);
    } finally {
      setLoadingDetail(false);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const [sessionList, providerList] = await Promise.all([
          listSessions(),
          listProviders(),
        ]);
        if (cancelled) return;
        setSessions(sessionList);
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
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err));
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
    setError(null);
    setActiveSessionId(id);
    try {
      await loadDetail(id);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCreateSession = async (id: string, title?: string) => {
    setError(null);
    try {
      const created = await createSession({
        id,
        title,
        provider_id: selectedProviderId,
        model: selectedModelId,
      });
      await refreshSessions();
      setActiveSessionId(created.id);
      await loadDetail(created.id);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteSession = async (id: string) => {
    setError(null);
    try {
      await deleteSession(id);
      await refreshSessions();
      if (activeSessionId === id) {
        setActiveSessionId(null);
        setActiveRecord(null);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSend = async (content: string) => {
    if (!activeSessionId) return;
    setError(null);
    setSending(true);
    try {
      await submitInbox(activeSessionId, { content });
      await Promise.all([loadDetail(activeSessionId), refreshSessions()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSending(false);
    }
  };

  const handleStop = async () => {
    if (!activeSessionId) return;
    setError(null);
    setStopping(true);
    try {
      await controlSession(activeSessionId, { action: "stop" });
      await Promise.all([loadDetail(activeSessionId), refreshSessions()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setStopping(false);
    }
  };

  return (
    <AppShell
      sidebar={
        <SessionSidebar
          sessions={sessions}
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
        onStop={() => void handleStop()}
        stopping={stopping}
      />
      {error && (
        <div className="border-b border-red-500/20 bg-red-500/10 px-5 py-2 text-xs text-red-700 dark:text-red-300">
          {error}
        </div>
      )}
      <MessageList
        messages={activeRecord?.messages ?? []}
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
