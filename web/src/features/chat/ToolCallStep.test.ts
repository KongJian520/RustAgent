import { describe, expect, it } from "vitest";
import {
  normalizeDisplayPath,
  parseFileEnvelope,
  toolCallQuery,
  toolCallRequest,
} from "./ToolCallStep";

describe("toolCallQuery", () => {
  it("prefers well-known path/query arguments for the collapsed chip", () => {
    expect(
      toolCallQuery({ path: "src/main.rs", content: "ignored" }),
    ).toBe("src/main.rs");
    expect(toolCallQuery({ query: "weather", limit: 5 })).toBe("weather");
    expect(toolCallQuery({ pattern: "TODO" })).toBe("TODO");
  });

  it("falls back to the first string argument or a compact record", () => {
    expect(toolCallQuery({ description: "check status" })).toBe(
      "check status",
    );
    expect(toolCallQuery({ limit: 5 })).toBe('{"limit":5}');
  });

  it("handles JSON strings, raw strings, and empty arguments", () => {
    expect(toolCallQuery('{"path":"README.md"}')).toBe("README.md");
    expect(toolCallQuery("plain text")).toBe("plain text");
    expect(toolCallQuery({})).toBe("");
    expect(toolCallQuery(undefined)).toBe("");
  });
});

describe("toolCallRequest", () => {
  it("pretty-prints structured arguments", () => {
    expect(toolCallRequest({ path: "a.ts", content: "x" })).toBe(
      '{\n  "path": "a.ts",\n  "content": "x"\n}',
    );
    expect(toolCallRequest(undefined)).toBe("{}");
    expect(toolCallRequest('{"path":"a.ts"}')).toBe('{\n  "path": "a.ts"\n}');
    expect(toolCallRequest("not-json")).toBe("not-json");
  });
});

describe("file tool result display", () => {
  it("parses the file envelope and strips the Windows verbatim prefix", () => {
    const envelope =
      "<path>\\\\?\\D:\\Code\\Rust\\RustAgent\\tools_demo.txt</path>\n" +
      "<type>file</type>\n" +
      "<content>\nCreated file\n</content>";

    expect(parseFileEnvelope(envelope)).toEqual({
      path: "D:\\Code\\Rust\\RustAgent\\tools_demo.txt",
      type: "file",
      content: "Created file",
    });
    expect(normalizeDisplayPath("\\\\?\\D:\\Code\\file.txt")).toBe(
      "D:\\Code\\file.txt",
    );
    expect(normalizeDisplayPath("\\\\?\\UNC\\server\\share\\file.txt")).toBe(
      "\\\\server\\share\\file.txt",
    );
  });

  it("keeps ordinary text results unchanged", () => {
    expect(parseFileEnvelope("plain tool result")).toBeNull();
    expect(normalizeDisplayPath("relative/file.txt")).toBe("relative/file.txt");
  });
});
