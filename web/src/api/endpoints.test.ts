import { afterEach, describe, expect, it, vi } from "vitest";
import {
  compactSession,
  controlSession,
  createSession,
  deleteSession,
  getSession,
  listSessions,
  submitInbox,
  updateSession,
} from "./sessions";
import {
  createProvider,
  deleteProvider,
  getProvider,
  listProviders,
  updateProvider,
} from "./providers";
import { listPresets } from "./presets";

afterEach(() => {
  vi.unstubAllGlobals();
});

function stubJson(body: unknown, status = 200) {
  const fetchMock = vi.fn().mockResolvedValue(
    status === 204
      ? new Response(null, { status: 204 })
      : new Response(JSON.stringify(body), {
          status,
          headers: { "Content-Type": "application/json" },
        }),
  );
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

describe("sessions API", () => {
  it("maps URL, method, and JSON body accurately", async () => {
    const listMock = stubJson([]);
    await listSessions();
    expect(listMock).toHaveBeenCalledWith("/api/sessions", expect.objectContaining({ method: "GET" }));

    const createMock = stubJson({ id: "s1" }, 201);
    await createSession({ id: "s1", provider_id: "openai", model: "gpt-4o" });
    expect(createMock).toHaveBeenCalledWith(
      "/api/sessions",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ id: "s1", provider_id: "openai", model: "gpt-4o" }),
      }),
    );

    const presetCreateMock = stubJson(
      { id: "s2", preset_id: "minimal" },
      201,
    );
    await createSession({
      id: "s2",
      provider_id: "openai",
      model: "gpt-4o",
      preset_id: "minimal",
    });
    expect(presetCreateMock).toHaveBeenCalledWith(
      "/api/sessions",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          id: "s2",
          provider_id: "openai",
          model: "gpt-4o",
          preset_id: "minimal",
        }),
      }),
    );

    const getMock = stubJson({ last_seq: 1 });
    await getSession("a/b");
    expect(getMock).toHaveBeenCalledWith("/api/sessions/a%2Fb", expect.objectContaining({ method: "GET" }));

    const updateMock = stubJson({ id: "s1", title: "Renamed", status: "archived" });
    const updated = await updateSession("s1", {
      title: "Renamed",
      status: "archived",
    });
    expect(updateMock).toHaveBeenCalledWith(
      "/api/sessions/s1",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({ title: "Renamed", status: "archived" }),
      }),
    );
    expect(updated).toEqual({
      id: "s1",
      title: "Renamed",
      status: "archived",
    });

    const submitMock = stubJson({ session_id: "s1", turn_id: "turn-1" }, 202);
    await submitInbox("s1", { content: "hi" });
    expect(submitMock).toHaveBeenCalledWith(
      "/api/sessions/s1/inbox",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ content: "hi" }),
      }),
    );

    const ctrlMock = stubJson(null, 204);
    await controlSession("s1", { action: "stop" });
    expect(ctrlMock).toHaveBeenCalledWith(
      "/api/sessions/s1/control",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ action: "stop" }),
      }),
    );

    const delMock = stubJson(null, 204);
    await deleteSession("s1");
    expect(delMock).toHaveBeenCalledWith("/api/sessions/s1", expect.objectContaining({ method: "DELETE" }));

    const compactMock = stubJson({
      session_id: "a/b",
      compacted_messages: 4,
      summary: "summary",
      tokens_before: 1000,
      tokens_after: 250,
    });
    const compacted = await compactSession("a/b");
    expect(compactMock).toHaveBeenCalledWith(
      "/api/sessions/a%2Fb/compact",
      expect.objectContaining({
        method: "POST",
        body: undefined,
        headers: {},
      }),
    );
    expect(compacted).toEqual({
      session_id: "a/b",
      compacted_messages: 4,
      summary: "summary",
      tokens_before: 1000,
      tokens_after: 250,
    });
  });

  it("surfaces session_busy when compacting an active turn", async () => {
    const busyMock = stubJson(
      {
        error: {
          code: "session_busy",
          message: "session has an active turn",
          details: {},
        },
      },
      409,
    );
    await expect(compactSession("s1")).rejects.toMatchObject({
      name: "ApiError",
      status: 409,
      code: "session_busy",
      message: "session has an active turn",
    });
    expect(busyMock).toHaveBeenCalledWith(
      "/api/sessions/s1/compact",
      expect.objectContaining({ method: "POST" }),
    );
  });
});

describe("presets API", () => {
  it("fetches /api/presets and unwraps the preset list", async () => {
    const presets = [
      {
        id: "standard",
        name: "Standard",
        description: "Full toolset",
        tools: ["current_time", "read", "write", "edit"],
      },
      {
        id: "minimal",
        name: "Minimal",
        description: "Files only",
        tools: ["read", "write", "edit"],
      },
    ];
    const listMock = stubJson({ presets });
    await expect(listPresets()).resolves.toEqual({ presets });
    expect(listMock).toHaveBeenCalledWith(
      "/api/presets",
      expect.objectContaining({ method: "GET" }),
    );
  });
});

describe("providers API", () => {
  it("maps URL, method, and JSON body accurately", async () => {
    const listMock = stubJson({ providers: [], diagnostics: [] });
    await listProviders();
    expect(listMock).toHaveBeenCalledWith("/api/providers", expect.objectContaining({ method: "GET" }));

    const getMock = stubJson({ id: "p1" });
    await getProvider("p1");
    expect(getMock).toHaveBeenCalledWith("/api/providers/p1", expect.objectContaining({ method: "GET" }));

    const payload = {
      id: "p1",
      name: "OpenAI",
      protocol: "openai_responses",
      base_url: "https://api.openai.com/v1/",
      credential_id: "openai-key",
      default_model: "gpt-4o",
      models: [],
    };
    const createMock = stubJson(payload, 201);
    await createProvider(payload);
    expect(createMock).toHaveBeenCalledWith(
      "/api/providers",
      expect.objectContaining({ method: "POST", body: JSON.stringify(payload) }),
    );

    const updatePayload = {
      name: "OpenAI Updated",
      protocol: "openai_responses",
      base_url: "https://api.openai.com/v1/",
      credential_id: "openai-key",
      default_model: "gpt-4o",
      models: [],
    };
    const updateMock = stubJson({ id: "p1", ...updatePayload });
    await updateProvider("p1", updatePayload);
    expect(updateMock).toHaveBeenCalledWith(
      "/api/providers/p1",
      expect.objectContaining({ method: "PUT", body: JSON.stringify(updatePayload) }),
    );

    const delMock = stubJson(null, 204);
    await deleteProvider("p1");
    expect(delMock).toHaveBeenCalledWith("/api/providers/p1", expect.objectContaining({ method: "DELETE" }));
  });
});
