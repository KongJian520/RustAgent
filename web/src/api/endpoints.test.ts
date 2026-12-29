import { afterEach, describe, expect, it, vi } from "vitest";
import {
  compactSession,
  controlSession,
  createSession,
  deleteSession,
  getSession,
  listSessions,
  regenerateSession,
  submitInbox,
  updateSession,
} from "./sessions";
import {
  createProvider,
  deleteProvider,
  discoverModels,
  discoverProviderModels,
  getProvider,
  listProviders,
  updateProvider,
} from "./providers";
import {
  createPreset,
  deletePreset,
  listPresets,
  updatePreset,
} from "./presets";
import {
  getWorkspacePolicy,
  updateWorkspacePolicy,
} from "./workspacePolicy";
import { getAuthStatus, loginWithPassword, logoutSession } from "./auth";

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

    const workspaceCreateMock = stubJson({ id: "s3" }, 201);
    await createSession({
      id: "s3",
      provider_id: "openai",
      model: "gpt-4o",
      workspace_root: "/tmp/project",
      system_prompt_override: "Be terse.",
    });
    expect(workspaceCreateMock).toHaveBeenCalledWith(
      "/api/sessions",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          id: "s3",
          provider_id: "openai",
          model: "gpt-4o",
          workspace_root: "/tmp/project",
          system_prompt_override: "Be terse.",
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

    const workspaceUpdateMock = stubJson({ id: "s1" });
    await updateSession("s1", {
      workspace_root: "/tmp/next",
      system_prompt_override: "",
    });
    expect(workspaceUpdateMock).toHaveBeenCalledWith(
      "/api/sessions/s1",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({
          workspace_root: "/tmp/next",
          system_prompt_override: "",
        }),
      }),
    );

    const submitMock = stubJson({ session_id: "s1", turn_id: "turn-1" }, 202);
    await submitInbox("s1", { content: "hi" });
    expect(submitMock).toHaveBeenCalledWith(
      "/api/sessions/s1/inbox",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ content: "hi" }),
      }),
    );

    const imageSubmitMock = stubJson(
      { session_id: "s1", turn_id: "turn-2" },
      202,
    );
    const images = [
      { mime_type: "image/png", data_base64: "QUJD", name: "shot.png" },
    ];
    await submitInbox("s1", { content: "", images });
    expect(imageSubmitMock).toHaveBeenCalledWith(
      "/api/sessions/s1/inbox",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ content: "", images }),
      }),
    );

    const regenerateMock = stubJson(
      { session_id: "s1", turn_id: "turn-3" },
      202,
    );
    const regenerated = await regenerateSession("s1", "turn-2");
    expect(regenerateMock).toHaveBeenCalledWith(
      "/api/sessions/s1/regenerate",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ turn_id: "turn-2" }),
      }),
    );
    expect(regenerated).toEqual({ session_id: "s1", turn_id: "turn-3" });

    const legacyRegenerateMock = stubJson(
      { session_id: "a/b", turn_id: "turn-9" },
      202,
    );
    const legacyRegenerated = await regenerateSession("a/b");
    expect(legacyRegenerateMock).toHaveBeenCalledWith(
      "/api/sessions/a%2Fb/regenerate",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({}),
      }),
    );
    expect(legacyRegenerated).toEqual({
      session_id: "a/b",
      turn_id: "turn-9",
    });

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

  it("surfaces session_busy when regenerating an active turn", async () => {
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
    await expect(regenerateSession("s1", "turn-2")).rejects.toMatchObject({
      name: "ApiError",
      status: 409,
      code: "session_busy",
      message: "session has an active turn",
    });
    expect(busyMock).toHaveBeenCalledWith(
      "/api/sessions/s1/regenerate",
      expect.objectContaining({ method: "POST" }),
    );
  });
});

describe("presets API", () => {
  it("fetches /api/presets with available tools", async () => {
    const presets = [
      {
        id: "standard",
        name: "Standard",
        description: "Full toolset",
        tools: ["current_time", "read", "write", "edit"],
        system_prompt: "You are helpful.",
        builtin: true,
      },
      {
        id: "minimal",
        name: "Minimal",
        description: "Files only",
        tools: ["read", "write", "edit"],
        system_prompt: null,
        builtin: true,
      },
    ];
    const available_tools = [
      { name: "read", description: "Read a workspace file" },
      { name: "write", description: "Write a workspace file" },
    ];
    const listMock = stubJson({ presets, available_tools });
    await expect(listPresets()).resolves.toEqual({ presets, available_tools });
    expect(listMock).toHaveBeenCalledWith(
      "/api/presets",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("creates, updates, and deletes custom presets", async () => {
    const createPayload = {
      id: "my-preset",
      name: "My Preset",
      description: "Custom instructions",
      system_prompt: "Be terse.",
      tools: ["read"],
    };
    const createMock = stubJson(
      { ...createPayload, builtin: false },
      201,
    );
    await expect(createPreset(createPayload)).resolves.toEqual({
      ...createPayload,
      builtin: false,
    });
    expect(createMock).toHaveBeenCalledWith(
      "/api/presets",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify(createPayload),
      }),
    );

    const updatePayload = {
      name: "My Preset Updated",
      description: "",
      system_prompt: null,
      tools: [],
    };
    const updateMock = stubJson({
      id: "my-preset",
      ...updatePayload,
      builtin: false,
    });
    await expect(updatePreset("my-preset", updatePayload)).resolves.toEqual({
      id: "my-preset",
      ...updatePayload,
      builtin: false,
    });
    expect(updateMock).toHaveBeenCalledWith(
      "/api/presets/my-preset",
      expect.objectContaining({
        method: "PUT",
        body: JSON.stringify(updatePayload),
      }),
    );

    const deleteMock = stubJson(null, 204);
    await deletePreset("my/preset");
    expect(deleteMock).toHaveBeenCalledWith(
      "/api/presets/my%2Fpreset",
      expect.objectContaining({ method: "DELETE" }),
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

    const draftDiscoverPayload = {
      protocol: "openai_chat",
      base_url: "https://api.openai.com/v1/",
      api_key: "sk-inline",
    };
    const draftDiscoverMock = stubJson({ models: ["gpt-4o"], details: [] });
    await discoverModels(draftDiscoverPayload);
    expect(draftDiscoverMock).toHaveBeenCalledWith(
      "/api/providers/discover-models",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify(draftDiscoverPayload),
      }),
    );

    const savedDiscoverMock = stubJson({ models: ["gpt-4o"], details: [] });
    await discoverProviderModels("my/provider");
    expect(savedDiscoverMock).toHaveBeenCalledWith(
      "/api/providers/my%2Fprovider/discover-models",
      expect.objectContaining({
        method: "POST",
        body: undefined,
      }),
    );
  });
});

describe("workspace policy API", () => {
  it("fetches and replaces global allowed roots", async () => {
    const getMock = stubJson({ global_allowed_roots: ["/tmp"] });
    await expect(getWorkspacePolicy()).resolves.toEqual({
      global_allowed_roots: ["/tmp"],
    });
    expect(getMock).toHaveBeenCalledWith(
      "/api/workspace-policy",
      expect.objectContaining({ method: "GET" }),
    );

    const putMock = stubJson({ global_allowed_roots: ["/tmp", "/data"] });
    await expect(
      updateWorkspacePolicy({ global_allowed_roots: ["/tmp", "/data"] }),
    ).resolves.toEqual({ global_allowed_roots: ["/tmp", "/data"] });
    expect(putMock).toHaveBeenCalledWith(
      "/api/workspace-policy",
      expect.objectContaining({
        method: "PUT",
        body: JSON.stringify({ global_allowed_roots: ["/tmp", "/data"] }),
      }),
    );
  });
});

describe("auth API", () => {
  it("checks status, logs in, and logs out", async () => {
    const statusMock = stubJson({ auth_required: true, authenticated: false });
    await expect(getAuthStatus()).resolves.toEqual({
      auth_required: true,
      authenticated: false,
    });
    expect(statusMock).toHaveBeenCalledWith(
      "/api/auth/status",
      expect.objectContaining({ method: "GET" }),
    );

    const loginMock = stubJson({ auth_required: true, authenticated: true });
    await expect(loginWithPassword("secret")).resolves.toEqual({
      auth_required: true,
      authenticated: true,
    });
    expect(loginMock).toHaveBeenCalledWith(
      "/api/auth/login",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ password: "secret" }),
      }),
    );

    const logoutMock = stubJson(null, 204);
    await logoutSession();
    expect(logoutMock).toHaveBeenCalledWith(
      "/api/auth/logout",
      expect.objectContaining({ method: "POST" }),
    );
  });
});
