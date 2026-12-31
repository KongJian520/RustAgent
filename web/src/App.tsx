import { lazy, Suspense, useCallback, useEffect, useState } from "react";
import { Tooltip } from "@base-ui/react/tooltip";
import { Outlet, useMatch, useNavigate } from "@tanstack/react-router";
import { ErrorBoundary } from "react-error-boundary";
import { getAuthStatus, logoutSession } from "./api/auth";
import { onUnauthorized } from "./api/client";
import { AppShell } from "./components/layout/AppShell";
import { AppErrorFallback } from "./components/ui/AppErrorFallback";
import { SectionErrorBoundary } from "./components/ui/SectionErrorBoundary";
import {
  GlobalToastProvider,
  pushGlobalToast,
  type ToastKind,
} from "./components/ui/Toaster";
import { LoginGate } from "./features/auth/LoginGate";
import {
  WorkspaceProvider,
  useSessionList,
  useWorkspaceActions,
  useWorkspaceConfig,
} from "./features/chat/WorkspaceContext";
import { SessionSidebar } from "./features/sessions/SessionSidebar";

const SettingsDialog = lazy(() =>
  import("./features/settings/SettingsDialog").then((m) => ({
    default: m.SettingsDialog,
  })),
);

const CommandPalette = lazy(() =>
  import("./components/CommandPalette").then((m) => ({
    default: m.CommandPalette,
  })),
);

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
  const { orderedSessions, loadingList } = useSessionList();
  const { providers, presets, availableTools, settingsOpen } =
    useWorkspaceConfig();
  const [settingsMounted, setSettingsMounted] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteMounted, setPaletteMounted] = useState(false);

  useEffect(() => {
    if (settingsOpen) {
      setSettingsMounted(true);
    }
  }, [settingsOpen]);

  useEffect(() => {
    if (paletteOpen) {
      setPaletteMounted(true);
    }
  }, [paletteOpen]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, []);
  const {
    setSettingsOpen,
    syncModelFromSession,
    refreshProviders,
    refreshPresets,
    removeSession,
    updateSession,
    onToast,
  } = useWorkspaceActions();

  const handleNewChat = useCallback(() => {
    void navigate({ to: "/" });
  }, [navigate]);

  const handleOpenSettings = useCallback(() => {
    setSettingsOpen(true);
  }, [setSettingsOpen]);

  const handleCloseSettings = useCallback(() => {
    setSettingsOpen(false);
  }, [setSettingsOpen]);

  const handleSelectSession = useCallback(
    (id: string) => {
      syncModelFromSession(id);
      void navigate({ to: "/chat/$sessionId", params: { sessionId: id } });
    },
    [navigate, syncModelFromSession],
  );

  const handleDeleteSession = useCallback(
    async (id: string) => {
      const ok = await removeSession(id);
      if (ok && activeSessionId === id) {
        void navigate({ to: "/", replace: true });
      }
    },
    [activeSessionId, navigate, removeSession],
  );

  const handleRenameSession = useCallback(
    async (id: string, title: string) => {
      return (await updateSession(id, { title })) !== null;
    },
    [updateSession],
  );

  const handleArchiveSession = useCallback(
    async (id: string, archived: boolean) => {
      const updated = await updateSession(id, {
        status: archived ? "archived" : "active",
      });
      if (updated && archived && activeSessionId === id) {
        void navigate({ to: "/", replace: true });
      }
      return updated !== null;
    },
    [activeSessionId, navigate, updateSession],
  );

  return (
    <AppShell
      sidebar={
        <SectionErrorBoundary resetKeys={[activeSessionId]} className="m-2">
          <SessionSidebar
            sessions={orderedSessions}
            activeSessionId={activeSessionId}
            hasProvider={providers.length > 0}
            loading={loadingList}
            onNewChat={handleNewChat}
            onOpenSettings={handleOpenSettings}
            onSelectSession={handleSelectSession}
            onDeleteSession={handleDeleteSession}
            onRenameSession={handleRenameSession}
            onArchiveSession={handleArchiveSession}
          />
        </SectionErrorBoundary>
      }
    >
      <SectionErrorBoundary resetKeys={[activeSessionId]} className="m-4">
        <Outlet />
      </SectionErrorBoundary>

      {settingsMounted && (
        <Suspense fallback={null}>
          <SettingsDialog
            open={settingsOpen}
            providers={providers}
            presets={presets}
            availableTools={availableTools}
            theme={theme}
            onSetTheme={onSetTheme}
            authRequired={authRequired}
            onLock={onLock}
            onClose={handleCloseSettings}
            onProvidersChanged={refreshProviders}
            onPresetsChanged={refreshPresets}
            onToast={onToast}
          />
        </Suspense>
      )}

      {paletteMounted && (
        <Suspense fallback={null}>
          <CommandPalette
            open={paletteOpen}
            onOpenChange={setPaletteOpen}
            sessions={orderedSessions}
            activeSessionId={activeSessionId}
            theme={theme}
            authRequired={authRequired}
            onNewChat={handleNewChat}
            onOpenSettings={handleOpenSettings}
            onToggleTheme={() =>
              onSetTheme(theme === "light" ? "dark" : "light")
            }
            onSelectSession={handleSelectSession}
            onLock={onLock}
          />
        </Suspense>
      )}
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
    <ErrorBoundary
      FallbackComponent={AppErrorFallback}
      resetKeys={[activeSessionId]}
    >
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
    </ErrorBoundary>
  );
}
