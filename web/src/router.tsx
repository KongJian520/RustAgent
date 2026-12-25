import { useEffect } from "react";
import {
  createRootRoute,
  createRoute,
  createRouter,
  useNavigate,
  useParams,
  useSearch,
} from "@tanstack/react-router";
import { Plus } from "lucide-react";
import { App } from "./App";
import { PresetTopologyEditor } from "./components/PresetTopologyEditor";
import { ThreadView } from "./components/ThreadView";
import { WelcomeView } from "./components/WelcomeView";
import { registerEnabledDomains } from "./domains";
import type { DomainPlugin } from "./sdk/domainPlugin";
import { getDomainPlugins } from "./sdk/registry";
import { useWorkbenchStore } from "./store/workbenchStore";

registerEnabledDomains();

function SessionNotFound({ sessionId }: { sessionId: string }) {
  const navigate = useNavigate();
  const { connected } = useWorkbenchStore();
  return (
    <div className="flex-1 flex flex-col items-center justify-center p-6 text-center space-y-3">
      <div className="text-[15px] font-medium" style={{ color: "var(--text-primary)" }}>
        {connected ? `未找到会话 (${sessionId})` : "正在连接后端并加载会话…"}
      </div>
      <p className="text-[12.5px] max-w-md" style={{ color: "var(--text-muted)" }}>
        该会话可能已被删除或尚未同步。你可以返回工作台首页新建对话或任务。
      </p>
      <button
        type="button"
        onClick={() => void navigate({ to: "/" })}
        className="h-8 px-3.5 rounded-lg text-[12.5px] font-medium flex items-center gap-1.5"
        style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
      >
        <Plus className="w-3.5 h-3.5" />
        返回工作台首页
      </button>
    </div>
  );
}

function ChatSessionPage() {
  const { sessionId } = chatRoute.useParams();
  const { sessions, selectSession } = useWorkbenchStore();

  useEffect(() => {
    selectSession(sessionId);
  }, [sessionId, selectSession]);

  const sess = sessions.find((s) => s.id === sessionId);
  if (!sess) {
    return <SessionNotFound sessionId={sessionId} />;
  }
  return <ThreadView />;
}

function createDomainSessionPage(plugin: DomainPlugin) {
  return function DomainSessionPage() {
    const params = useParams({ strict: false }) as { sessionId?: string };
    const sessionId = params.sessionId ?? "";
    const search = (useSearch({ strict: false }) ?? {}) as Record<string, unknown>;
    const navigate = useNavigate();
    const { sessions, selectSession } = useWorkbenchStore();

    useEffect(() => {
      if (sessionId) {
        selectSession(sessionId);
      }
    }, [sessionId, selectSession]);

    const sess = sessions.find((s) => s.id === sessionId);
    if (!sess) {
      return <SessionNotFound sessionId={sessionId} />;
    }

    const SessionView = plugin.SessionView;
    return (
      <SessionView
        session={sess}
        search={search}
        onUpdateSearch={(updater, replace = true) => {
          const nextSearch = updater(search);
          void navigate({
            to: `${plugin.routePrefix}/${sessionId}`,
            search: nextSearch as never,
            replace,
          });
        }}
      />
    );
  };
}

const rootRoute = createRootRoute({
  component: App,
});

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: WelcomeView,
});

const chatRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/chat/$sessionId",
  component: ChatSessionPage,
});

const presetsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/presets",
  component: PresetTopologyEditor,
});

const domainRoutes = getDomainPlugins().map((plugin) =>
  createRoute({
    getParentRoute: () => rootRoute,
    path: `${plugin.routePrefix}/$sessionId`,
    validateSearch: (search: Record<string, unknown>) => search,
    component: createDomainSessionPage(plugin),
  }),
);

const routeTree = rootRoute.addChildren([
  indexRoute,
  chatRoute,
  ...domainRoutes,
  presetsRoute,
]);

export const router = createRouter({
  routeTree,
  defaultPreload: "intent",
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
