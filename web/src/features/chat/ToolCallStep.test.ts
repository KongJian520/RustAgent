import { describe, expect, it } from "vitest";
import {
  normalizeDisplayPath,
  parseFileEnvelope,
  toolCallQuery,
  toolCallRequest,
} from "./ToolCallStep";
import {
  computeUnifiedDiffLines,
  parseEditDiffArgs,
  parseSubagentResult,
  parseWebSearchResults,
} from "./ToolResultViews";

describe("toolCallQuery", () => {
  it("prefers well-known path/query arguments for the collapsed chip", () => {
    expect(
      toolCallQuery({ label: "Audit locks", prompt: "inspect sqlite" }),
    ).toBe("Audit locks");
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

describe("dedicated tool result parsers", () => {
  it("parses edit diff arguments into removed and added lines", () => {
    expect(
      parseEditDiffArgs({
        path: "src/app.ts",
        old_string: "a\nb",
        new_string: "a\nc\nd",
      }),
    ).toEqual({
      path: "src/app.ts",
      removedLines: ["a", "b"],
      addedLines: ["a", "c", "d"],
    });
    expect(parseEditDiffArgs({ path: "src/app.ts" })).toBeNull();
  });

  it("computes LCS diff lines with context and inline changed span", () => {
    const lines = computeUnifiedDiffLines(
      ["const a = 1;", "const b = 2;", "const c = 3;"],
      ["const a = 1;", "const b = 99;", "const c = 3;"],
    );
    expect(lines.map((l) => l.kind)).toEqual([
      "context",
      "removed",
      "added",
      "context",
    ]);
    expect(lines[1]?.highlightRange).toEqual([10, 11]);
    expect(lines[2]?.highlightRange).toEqual([10, 12]);
  });

  it("parses search_web nonce-wrapped results and drops unsafe URLs", () => {
    const raw =
      'EXTERNAL UNTRUSTED WEB DATA\n\n<untrusted_web_content kind="search_web" source="rust" nonce="abc123">\n' +
      "1. Rust Lang\n   URL: https://www.rust-lang.org/\n   Site: rust-lang.org (2026-01-01)\n   Summary: Fast systems language.\n" +
      "2. Bad Link\n   URL: javascript:alert(1)\n   Summary: Ignored.\n" +
      "</untrusted_web_content nonce=\"abc123\">";
    expect(parseWebSearchResults(raw)).toEqual([
      {
        title: "Rust Lang",
        url: "https://www.rust-lang.org/",
        site: "rust-lang.org (2026-01-01)",
        summary: "Fast systems language.",
      },
    ]);
  });

  it("parses subagent result envelopes cleanly", () => {
    const raw =
      '<subagent label="Audit locks" mode="read_only" preset="researcher" model="openai/gpt-5" status="completed" steps="3" tool_calls="5" tokens="4200">\n' +
      "Found **two** lock sites.\n" +
      "</subagent>";
    expect(parseSubagentResult(raw)).toEqual({
      label: "Audit locks",
      mode: "read_only",
      preset: "researcher",
      model: "openai/gpt-5",
      status: "completed",
      steps: 3,
      toolCalls: 5,
      tokens: 4200,
      summary: "Found **two** lock sites.",
    });
    expect(parseSubagentResult("plain text")).toBeNull();
  });
});
