import { useEffect, useState } from "react";
import { AssistantRuntimeProvider } from "@assistant-ui/react";
import { Outlet, useNavigate, useRouterState } from "@tanstack/react-router";
import {
  AlertCircle,
  PanelLeftOpen,
  PanelRight,
  Pause,
  Play,
  RefreshCw,
  Square,
} from "lucide-react";
import { ConnectionDialog } from "./components/ConnectionDialog";
import { GlobalToastProvider } from "./components/GlobalToaster";
import { Sidebar } from "./components/Sidebar";
import { useWorkbenchRuntime } from "./runtime/useWorkbenchRuntime";
import { getDomainPluginByMode, getDomainPluginByPath } from "./sdk/registry";
import { useWorkbenchStore } from "./store/workbenchStore";

export function App() {
  const runtime = useWorkbenchRuntime();
  const [connOpen, setConnOpen] = useState(false);
  const navigate = useNavigate();
  const pathname = useRouterState({ select: (s) => s.location.pathname });

  const {
    sessions,
    activeSessionId,
    connected,
    connectionError,
    sidebarOpen,
    inspectorOpen,
    setSidebarOpen,
    setInspectorOpen,
    togglePause,
    stopSession,
    syncFromServer,
  } = useWorkbenchStore();

  useEffect(() => {
    void syncFromServer();
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        void navigate({ to: "/" });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [syncFromServer, navigate]);

  const pathPlugin = getDomainPluginByPath(pathname);
  const isChatRoute = pathname.startsWith("/chat/");
  const isSessionRoute = Boolean(pathPlugin) || isChatRoute;
  const sess = isSessionRoute ? sessions.find((s) => s.id === activeSessionId) : undefined;
  const activePlugin = pathPlugin ?? (sess ? getDomainPluginByMode(sess.mode) : undefined);
  const ActiveInspector = activePlugin?.InspectorDrawer;

  return (
    <GlobalToastProvider>
      <AssistantRuntimeProvider runtime={runtime}>
        <Sidebar onOpenConnection={() => setConnOpen(true)} />

        <main className="flex-1 min-w-0 h-full flex flex-col" style={{ background: "var(--bg-canvas)" }}>
          <header
            className="h-14 px-4 flex items-center justify-between gap-3 shrink-0 border-b"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <div className="flex items-center gap-2 min-w-0">
              {!sidebarOpen && (
                <button
                  type="button"
                  onClick={() => setSidebarOpen(true)}
                  className="bui-icon-btn w-8 h-8 flex items-center justify-center shrink-0"
                  aria-label="展开侧栏"
                >
                  <PanelLeftOpen className="w-4 h-4" />
                </button>
              )}
              <h1 className="text-[14px] font-medium truncate">
                {sess
                  ? sess.title
                  : pathname.startsWith("/presets")
                    ? "预设与拓扑编排"
                    : "RustAgent 工作台"}
              </h1>
              {sess && (
                <span
                  className="hidden sm:inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-medium shrink-0"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                >
                  <span
                    className={`w-1.5 h-1.5 rounded-full ${sess.status === "running" ? "dot-pulse" : ""}`}
                    style={{
                      background:
                        sess.status === "running"
                          ? "var(--status-run)"
                          : sess.status === "paused"
                            ? "var(--status-wait)"
                            : sess.status === "error" || sess.status === "stopped"
                              ? "#dc2626"
                              : "var(--text-muted)",
                    }}
                  />
                  <span>
                    {sess.status === "running"
                      ? (activePlugin?.runningStatusLabel ?? "生成中")
                      : sess.status === "paused"
                        ? "已暂停"
                        : sess.status === "stopped"
                          ? "已终止"
                          : sess.status === "error"
                            ? "执行异常"
                            : (activePlugin?.doneStatusLabel ?? "直接对话")}
                  </span>
                </span>
              )}
            </div>

            {sess && (
              <div className="flex items-center gap-1.5 shrink-0">
                {activePlugin?.supportsPause &&
                  (sess.status === "running" || sess.status === "paused") && (
                    <button
                      type="button"
                      onClick={() => void togglePause()}
                      className="bui-icon-btn h-8 px-2.5 text-[12px] font-medium flex items-center gap-1.5"
                    >
                      {sess.status === "running" ? (
                        <>
                          <Pause className="w-3.5 h-3.5" />
                          <span className="hidden sm:inline">暂停</span>
                        </>
                      ) : (
                        <>
                          <Play className="w-3.5 h-3.5" />
                          <span className="hidden sm:inline">继续</span>
                        </>
                      )}
                    </button>
                  )}
                {(sess.status === "running" || sess.status === "paused") && (
                  <button
                    type="button"
                    onClick={() => void stopSession()}
                    title="强制终止当前任务"
                    className="h-8 px-2.5 rounded-lg text-[12px] font-medium flex items-center gap-1.5 border transition-colors hover:opacity-85"
                    style={{
                      borderColor: "rgba(220, 38, 38, 0.35)",
                      color: "#dc2626",
                      background: "rgba(220, 38, 38, 0.08)",
                    }}
                  >
                    <Square className="w-3 h-3 fill-current" />
                    <span className="hidden sm:inline">强制终止</span>
                  </button>
                )}
                {activePlugin?.supportsInspector && ActiveInspector && (
                  <button
                    type="button"
                    onClick={() => setInspectorOpen(!inspectorOpen)}
                    className="h-8 px-2.5 rounded-lg text-[12px] font-medium flex items-center gap-1.5"
                    style={{ background: "var(--bg-subtle)", color: "var(--text-primary)" }}
                    title="打开侧边审计与队列抽屉"
                  >
                    <PanelRight className="w-3.5 h-3.5" />
                    <span className="hidden sm:inline">审计</span>
                  </button>
                )}
              </div>
            )}
          </header>

          {(!connected || connectionError) && (
            <div
              className="px-4 py-2 border-b flex items-center justify-between gap-3 text-[12px] shrink-0"
              style={{
                background: "var(--bg-subtle)",
                borderColor: "var(--border-hairline)",
                color: "var(--text-secondary)",
              }}
            >
              <div className="flex items-center gap-2 min-w-0">
                <AlertCircle className="w-3.5 h-3.5 shrink-0" style={{ color: "#dc2626" }} />
                <span className="truncate">
                  {connectionError ?? "尚未连接到 RustAgent 后端，请启动 ai-harness serve 或检查连接地址。"}
                </span>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => void syncFromServer()}
                  className="h-7 px-2.5 rounded-md border text-[11.5px] font-medium flex items-center gap-1"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  <RefreshCw className="w-3 h-3" />
                  重试
                </button>
                <button
                  type="button"
                  onClick={() => setConnOpen(true)}
                  className="h-7 px-2.5 rounded-md text-[11.5px] font-medium"
                  style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                >
                  配置连接
                </button>
              </div>
            </div>
          )}

          <Outlet />
        </main>

        {pathPlugin && ActiveInspector && <ActiveInspector />}
        <ConnectionDialog open={connOpen} onOpenChange={setConnOpen} />
      </AssistantRuntimeProvider>
    </GlobalToastProvider>
  );
}
