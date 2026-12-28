import {
  createRootRoute,
  createRoute,
  createRouter,
  useMatch,
  useNavigate,
  type RouterHistory,
} from "@tanstack/react-router";
import { Button } from "@base-ui/react/button";
import { useTranslation } from "react-i18next";
import { Plus } from "lucide-react";
import App from "./App";
import { ChatPage } from "./features/chat/ChatPage";

/**
 * Pathless layout route shared exclusively by `/` and `/chat/$sessionId`.
 * Keeps a single `<ChatPage>` + `<Composer>` mounted across Welcome <-> Chat
 * transitions for GPU FLIP continuity, while allowing future routes (and 404)
 * to render without mounting the chat stage.
 */
function ChatStageLayout() {
  const navigate = useNavigate();
  const chatMatch = useMatch({
    from: "/_chat/chat/$sessionId",
    shouldThrow: false,
  });
  const sessionId = chatMatch?.params.sessionId ?? null;

  return (
    <ChatPage
      sessionId={sessionId}
      onNavigateToSession={(id) =>
        void navigate({ to: "/chat/$sessionId", params: { sessionId: id } })
      }
      onNavigateHome={() => void navigate({ to: "/" })}
    />
  );
}

function ChatRouteStub() {
  return null;
}

function NotFoundPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();

  return (
    <section className="flex flex-1 flex-col items-center justify-center space-y-3 p-6 text-center">
      <div
        className="text-[15px] font-medium"
        style={{ color: "var(--text-primary)" }}
      >
        {t("pageNotFoundTitle")}
      </div>
      <p
        className="max-w-md text-[12.5px]"
        style={{ color: "var(--text-muted)" }}
      >
        {t("pageNotFoundDesc")}
      </p>
      <Button
        type="button"
        onClick={() => void navigate({ to: "/" })}
        className="inline-flex h-8 items-center gap-1.5 rounded-lg px-3.5 text-[12.5px] font-medium"
        style={{
          background: "var(--accent-solid)",
          color: "var(--accent-solid-text)",
        }}
      >
        <Plus className="h-3.5 w-3.5" />
        <span>{t("backToHome")}</span>
      </Button>
    </section>
  );
}

export function createAppRouter(history?: RouterHistory) {
  const rootRoute = createRootRoute({
    component: App,
    notFoundComponent: NotFoundPage,
  });

  const chatStageRoute = createRoute({
    getParentRoute: () => rootRoute,
    id: "_chat",
    component: ChatStageLayout,
  });

  const indexRoute = createRoute({
    getParentRoute: () => chatStageRoute,
    path: "/",
    component: ChatRouteStub,
  });

  const chatRoute = createRoute({
    getParentRoute: () => chatStageRoute,
    path: "/chat/$sessionId",
    component: ChatRouteStub,
  });

  const routeTree = rootRoute.addChildren([
    chatStageRoute.addChildren([indexRoute, chatRoute]),
  ]);

  return createRouter({
    routeTree,
    history,
  });
}

export type AppRouter = ReturnType<typeof createAppRouter>;

declare module "@tanstack/react-router" {
  interface Register {
    router: AppRouter;
  }
}
