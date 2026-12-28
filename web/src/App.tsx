import { useCallback, useState } from "react";
import { Outlet, useMatch, useNavigate } from "@tanstack/react-router";
import { AppShell } from "./components/layout/AppShell";
import {
  GlobalToastProvider,
  pushGlobalToast,
  type ToastKind,
} from "./components/ui/Toaster";
import {
  WorkspaceProvider,
  useWorkspace,
} from "./features/chat/WorkspaceContext";
import { SessionSidebar } from "./features/sessions/SessionSidebar";
import { SettingsDialog } from "./features/settings/SettingsDialog";

function RootChrome({
  activeSessionId,
  theme,
  onSetTheme,
}: {
  activeSessionId: string | null;
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
}) {
  const navigate = useNavigate();
  const {
    orderedSessions,
    providers,
    loadingList,
    settingsOpen,
    setSettingsOpen,
    syncModelFromSession,
    refreshProviders,
    removeSession,
    onToast,
  } = useWorkspace();

  const handleSelectSession = (id: string) => {
    syncModelFromSession(id);
    void navigate({ to: "/chat/$sessionId", params: { sessionId: id } });
  };

  const handleDeleteSession = async (id: string) => {
    const ok = await removeSession(id);
    if (ok && activeSessionId === id) {
      void navigate({ to: "/", replace: true });
    }
  };

  return (
    <AppShell
      sidebar={
        <SessionSidebar
          sessions={orderedSessions}
          activeSessionId={activeSessionId}
          hasProvider={providers.length > 0}
          loading={loadingList}
          onNewChat={() => void navigate({ to: "/" })}
          onOpenSettings={() => setSettingsOpen(true)}
          onSelectSession={handleSelectSession}
          onDeleteSession={handleDeleteSession}
        />
      }
    >
      <Outlet />

      <SettingsDialog
        open={settingsOpen}
        providers={providers}
        theme={theme}
        onSetTheme={onSetTheme}
        onClose={() => setSettingsOpen(false)}
        onProvidersChanged={refreshProviders}
        onToast={onToast}
      />
    </AppShell>
  );
}

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">("light");
  const chatMatch = useMatch({
    from: "/_chat/chat/$sessionId",
    shouldThrow: false,
  });
  const activeSessionId = chatMatch?.params.sessionId ?? null;

  const pushToast = useCallback((kind: ToastKind, message: string) => {
    pushGlobalToast(kind, message);
  }, []);

  const handleSetTheme = (next: "light" | "dark") => {
    setTheme(next);
    document.documentElement.setAttribute("data-theme", next);
  };

  return (
    <GlobalToastProvider>
      <WorkspaceProvider activeSessionId={activeSessionId} onToast={pushToast}>
        <RootChrome
          activeSessionId={activeSessionId}
          theme={theme}
          onSetTheme={handleSetTheme}
        />
      </WorkspaceProvider>
    </GlobalToastProvider>
  );
}
