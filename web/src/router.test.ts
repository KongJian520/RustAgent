import { createMemoryHistory } from "@tanstack/react-router";
import { describe, expect, it } from "vitest";
import { createAppRouter } from "./router";

function makeTestRouter(initialPath: string) {
  const history = createMemoryHistory({ initialEntries: [initialPath] });
  const router = createAppRouter(history);
  return { router, history };
}

describe("createAppRouter", () => {
  it("matches welcome route at / inside shared _chat layout", async () => {
    const { router } = makeTestRouter("/");
    await router.load();
    const ids = router.state.matches.map((m) => m.routeId);
    expect(ids).toContain("/_chat");
    expect(ids).toContain("/_chat/");
  });

  it("matches /chat/$sessionId and extracts sessionId param", async () => {
    const { router } = makeTestRouter("/chat/demo-1");
    await router.load();
    const chatMatch = router.state.matches.find(
      (m) => m.routeId === "/_chat/chat/$sessionId",
    );
    expect(chatMatch?.params).toEqual({ sessionId: "demo-1" });
  });

  it("builds typed routes and syncs across history push, back, and forward", async () => {
    const { router, history } = makeTestRouter("/");
    await router.load();

    const locA = router.buildLocation({
      to: "/chat/$sessionId",
      params: { sessionId: "sess-a" },
    });
    expect(locA.pathname).toBe("/chat/sess-a");
    history.push(locA.href);
    await router.load();
    expect(router.state.location.pathname).toBe("/chat/sess-a");

    const locB = router.buildLocation({
      to: "/chat/$sessionId",
      params: { sessionId: "sess-b" },
    });
    expect(locB.pathname).toBe("/chat/sess-b");
    history.push(locB.href);
    await router.load();
    expect(router.state.location.pathname).toBe("/chat/sess-b");

    history.back();
    await router.load();
    expect(router.state.location.pathname).toBe("/chat/sess-a");

    history.forward();
    await router.load();
    expect(router.state.location.pathname).toBe("/chat/sess-b");
  });

  it("does not mount _chat stage for unknown paths", async () => {
    const { router } = makeTestRouter("/does-not-exist");
    await router.load();
    const ids = router.state.matches.map((m) => m.routeId);
    expect(ids).toEqual(["__root__"]);
  });
});
