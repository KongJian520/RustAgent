import { describe, expect, it } from "vitest";
import {
  buildConfigFromDraft,
  createDraftFromConfig,
  DEFAULT_CALL_TIMEOUT_MS,
  DEFAULT_STARTUP_TIMEOUT_MS,
  parseTimeoutMs,
  rowsToRecord,
} from "./mcpForm";

describe("mcpForm helpers", () => {
  it("converts key-value rows while dropping blank keys", () => {
    expect(
      rowsToRecord([
        { id: "1", key: "  FOO ", value: "bar" },
        { id: "2", key: "   ", value: "ignored" },
        { id: "3", key: "BAZ", value: "" },
      ]),
    ).toEqual({ FOO: "bar", BAZ: "" });
  });

  it("parses positive integer timeouts and falls back on invalid input", () => {
    expect(parseTimeoutMs("45000", DEFAULT_STARTUP_TIMEOUT_MS)).toBe(45_000);
    expect(parseTimeoutMs("-5", DEFAULT_STARTUP_TIMEOUT_MS)).toBe(
      DEFAULT_STARTUP_TIMEOUT_MS,
    );
    expect(parseTimeoutMs("abc", DEFAULT_CALL_TIMEOUT_MS)).toBe(
      DEFAULT_CALL_TIMEOUT_MS,
    );
  });

  it("round-trips stdio config with env and timeouts", () => {
    const initial = {
      id: "zword",
      enabled: true,
      description: "Binary analysis",
      transport: {
        type: "stdio" as const,
        command: "D:\\zword\\zword-mcp.exe",
        args: ["--store", "D:\\store"],
        cwd: "D:\\zword",
        env: { RUST_LOG: "info" },
      },
      tool_loading: "on_demand" as const,
      startup_timeout_ms: 45_000,
      call_timeout_ms: 120_000,
    };

    const draft = createDraftFromConfig(initial);
    expect(buildConfigFromDraft(draft, true)).toEqual(initial);
  });

  it("round-trips http config with headers and credential_id", () => {
    const initial = {
      id: "remote",
      enabled: false,
      description: "Remote MCP",
      transport: {
        type: "http" as const,
        url: "https://mcp.example.com",
        credential_id: "cred-1",
        headers: { "X-Team": "core" },
      },
      tool_loading: "eager" as const,
      startup_timeout_ms: 20_000,
      call_timeout_ms: 60_000,
    };

    const draft = createDraftFromConfig(initial);
    expect(buildConfigFromDraft(draft, false)).toEqual(initial);
  });
});
