import { afterEach, describe, expect, it, vi } from "vitest";
import { apiRequest } from "./client";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("apiRequest", () => {
  it("parses JSON success responses", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
    vi.stubGlobal("fetch", fetchMock);

    const data = await apiRequest<{ ok: boolean }>("/api/test");
    expect(data).toEqual({ ok: true });
    expect(fetchMock).toHaveBeenCalledWith("/api/test", {
      method: "GET",
      headers: {},
      body: undefined,
      credentials: "same-origin",
      signal: undefined,
    });
  });

  it("throws ApiError from backend error envelope", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            error: {
              code: "session_not_found",
              message: "session not found",
              details: {},
            },
          }),
          { status: 404, headers: { "Content-Type": "application/json" } },
        ),
      ),
    );

    await expect(apiRequest("/api/sessions/missing")).rejects.toMatchObject({
      name: "ApiError",
      status: 404,
      code: "session_not_found",
      message: "session not found",
    });
  });

  it("handles non-JSON error responses", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response("Bad Gateway", { status: 502 }),
      ),
    );

    await expect(apiRequest("/api/test")).rejects.toMatchObject({
      name: "ApiError",
      status: 502,
      code: "http_error",
      message: "Bad Gateway",
    });
  });

  it("returns undefined for 204 No Content", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(new Response(null, { status: 204 })),
    );

    const result = await apiRequest<void>("/api/sessions/s1", {
      method: "DELETE",
    });
    expect(result).toBeUndefined();
  });
});
