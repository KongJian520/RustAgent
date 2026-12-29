import { useCallback, useEffect, useState } from "react";
import { Tooltip } from "@base-ui/react/tooltip";
import { Outlet, useMatch, useNavigate } from "@tanstack/react-router";
import { getAuthStatus, logoutSession } from "./api/auth";
import { onUnauthorized } from "./api/client";
import { AppShell } from "./components/layout/AppShell";
import {
  GlobalToastProvider,
  pushGlobalToast,
  type ToastKind,
} from "./components/ui/Toaster";
import { LoginGate } from "./features/auth/LoginGate";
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
  authRequired,
  onLock,
}: {
  activeSessionId: string | null;
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
  authRequired: boolean;
  onLock: () => Promise<void>;
}) {
  const navigate = useNavigate();
  const {
    orderedSessions,
    providers,
    presets,
    availableTools,
    loadingList,
    settingsOpen,
    setSettingsOpen,
    syncModelFromSession,
    refreshProviders,
    refreshPresets,
    removeSession,
    updateSession,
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

  const handleRenameSession = async (id: string, title: string) => {
    return (await updateSession(id, { title })) !== null;
  };

  const handleArchiveSession = async (id: string, archived: boolean) => {
    const updated = await updateSession(id, {
      status: archived ? "archived" : "active",
    });
    if (updated && archived && activeSessionId === id) {
      void navigate({ to: "/", replace: true });
    }
    return updated !== null;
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
          onRenameSession={handleRenameSession}
          onArchiveSession={handleArchiveSession}
        />
      }
    >
      <Outlet />

      <SettingsDialog
        open={settingsOpen}
        providers={providers}
        presets={presets}
        availableTools={availableTools}
        theme={theme}
        onSetTheme={onSetTheme}
        authRequired={authRequired}
        onLock={onLock}
        onClose={() => setSettingsOpen(false)}
        onProvidersChanged={refreshProviders}
        onPresetsChanged={refreshPresets}
        onToast={onToast}
      />
    </AppShell>
  );
}

const THEME_STORAGE_KEY = "harness-theme";

function loadInitialTheme(): "light" | "dark" {
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (stored === "light" || stored === "dark") return stored;
  } catch {
    // Ignore storage access failures (private mode, disabled storage).
  }
  return "light";
}

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">(loadInitialTheme);
  const [authState, setAuthState] = useState<{
    checked: boolean;
    required: boolean;
    authenticated: boolean;
  }>({ checked: false, required: false, authenticated: false });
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
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, next);
    } catch {
      // Ignore storage access failures (private mode, disabled storage).
    }
  };

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  useEffect(() => {
    const controller = new AbortController();
    getAuthStatus(controller.signal)
      .then((status) => {
        setAuthState({
          checked: true,
          required: status.auth_required,
          authenticated: status.authenticated,
        });
      })
      .catch(() => {
        if (controller.signal.aborted) return;
        setAuthState({ checked: true, required: true, authenticated: false });
      });
    return () => controller.abort();
  }, []);

  useEffect(() => {
    return onUnauthorized(() => {
      setAuthState({
        checked: true,
        required: true,
        authenticated: false,
      });
    });
  }, []);

  const handleLock = useCallback(async () => {
    try {
      await logoutSession();
    } catch {
      // Clear local authenticated state even if the session already expired.
    }
    setAuthState((prev) => ({
      ...prev,
      checked: true,
      authenticated: false,
    }));
  }, []);

  if (!authState.checked) {
    return (
      <main
        className="min-h-screen w-full"
        style={{ background: "var(--bg-canvas)" }}
      />
    );
  }

  if (authState.required && !authState.authenticated) {
    return (
      <GlobalToastProvider>
        <LoginGate
          onUnlocked={() =>
            setAuthState({
              checked: true,
              required: true,
              authenticated: true,
            })
          }
        />
      </GlobalToastProvider>
    );
  }

  return (
    <GlobalToastProvider>
      <Tooltip.Provider>
        <WorkspaceProvider activeSessionId={activeSessionId} onToast={pushToast}>
          <RootChrome
            activeSessionId={activeSessionId}
            theme={theme}
            onSetTheme={handleSetTheme}
            authRequired={authState.required}
            onLock={handleLock}
          />
        </WorkspaceProvider>
      </Tooltip.Provider>
    </GlobalToastProvider>
  );
}
