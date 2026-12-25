import { useEffect } from "react";
import {
  createRootRoute,
  createRoute,
  createRouter,
  useNavigate,
} from "@tanstack/react-router";
import { Plus } from "lucide-react";
import { App } from "./App";
import { PresetTopologyEditor } from "./components/PresetTopologyEditor";
import { SolveWarRoomView, type SolveViewMode } from "./components/SolveWarRoomView";
import { ThreadView } from "./components/ThreadView";
import { WelcomeView } from "./components/WelcomeView";
import { useWorkbenchStore } from "./store/workbenchStore";

function SessionNotFound({ sessionId }: { sessionId: string }) {
  const navigate = useNavigate();
  const { connected } = useWorkbenchStore();
  return (
    <div className="flex-1 flex flex-col items-center justify-center p-6 text-center space-y-3">
      <div className="text-[15px] font-medium" style={{ color: "var(--text-primary)" }}>
        {connected ? `未找到会话 (${sessionId})` : "正在连接后端并加载会话…"}
      </div>
      <p className="text-[12.5px] max-w-md" style={{ color: "var(--text-muted)" }}>
        该会话可能已被删除或尚未同步。你可以返回工作台首页新建对话或黑板任务。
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

function SolveSessionPage() {
  const { sessionId } = solveRoute.useParams();
  const search = solveRoute.useSearch();
  const navigate = useNavigate();
  const { sessions, selectSession } = useWorkbenchStore();

  useEffect(() => {
    selectSession(sessionId);
  }, [sessionId, selectSession]);

  const sess = sessions.find((s) => s.id === sessionId);
  if (!sess) {
    return <SessionNotFound sessionId={sessionId} />;
  }

  const viewMode: SolveViewMode =
    search.view === "dag" || search.view === "timeline" || search.view === "ledger"
      ? search.view
      : "tree";

  return (
    <SolveWarRoomView
      session={sess}
      viewMode={viewMode}
      chatOpen={search.chat === "open"}
      focusNodeId={search.focus}
      onSetViewMode={(view) => {
        void navigate({
          to: "/solve/$sessionId",
          params: { sessionId },
          search: (prev) => ({ ...prev, view }),
          replace: true,
        });
      }}
      onSetChatOpen={(open) => {
        void navigate({
          to: "/solve/$sessionId",
          params: { sessionId },
          search: (prev) => ({ ...prev, chat: open ? "open" : "closed" }),
          replace: true,
        });
      }}
      onFocusNodeChange={(focus) => {
        void navigate({
          to: "/solve/$sessionId",
          params: { sessionId },
          search: (prev) => ({ ...prev, focus }),
          replace: true,
        });
      }}
      onInspectInDag={(nodeId) => {
        void navigate({
          to: "/solve/$sessionId",
          params: { sessionId },
          search: (prev) => ({ ...prev, view: "dag", focus: nodeId }),
        });
      }}
    />
  );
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

const solveRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/solve/$sessionId",
  validateSearch: (
    search: Record<string, unknown>,
  ): { view?: SolveViewMode; chat?: "open" | "closed"; focus?: string } => ({
    view:
      search.view === "dag" ||
      search.view === "tree" ||
      search.view === "timeline" ||
      search.view === "ledger"
        ? search.view
        : undefined,
    chat:
      search.chat === "open"
        ? "open"
        : search.chat === "closed"
          ? "closed"
          : undefined,
    focus:
      typeof search.focus === "string" && search.focus.length > 0
        ? search.focus
        : undefined,
  }),
  component: SolveSessionPage,
});

const presetsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/presets",
  component: PresetTopologyEditor,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  chatRoute,
  solveRoute,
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
