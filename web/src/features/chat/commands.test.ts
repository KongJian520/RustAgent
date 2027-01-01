import { describe, expect, it } from "vitest";
import {
  applySlashMenuSelection,
  extractActiveSlashQuery,
  filterSlashMenuItems,
  parseComposerCommand,
  type SlashMenuItem,
} from "./commands";

describe("parseComposerCommand", () => {
  it("recognizes exactly /compact after trimming surrounding whitespace", () => {
    expect(parseComposerCommand("/compact")).toBe("compact");
    expect(parseComposerCommand("  /compact\n")).toBe("compact");
    expect(parseComposerCommand("\t/compact  ")).toBe("compact");
  });

  it("recognizes exactly /todos after trimming surrounding whitespace", () => {
    expect(parseComposerCommand("/todos")).toBe("todos");
    expect(parseComposerCommand("  /todos\n")).toBe("todos");
    expect(parseComposerCommand("/todos extra")).toBeNull();
  });

  it("leaves messages that merely mention /compact as normal text", () => {
    expect(parseComposerCommand("")).toBeNull();
    expect(parseComposerCommand("   ")).toBeNull();
    expect(parseComposerCommand("/compact now")).toBeNull();
    expect(parseComposerCommand("please run /compact")).toBeNull();
    expect(parseComposerCommand("/COMPACT")).toBeNull();
    expect(parseComposerCommand("/compact/")).toBeNull();
    expect(parseComposerCommand("//compact")).toBeNull();
    expect(parseComposerCommand("hello")).toBeNull();
  });
});

describe("slash command autocomplete helpers", () => {
  const items: SlashMenuItem[] = [
    {
      id: "cmd:compact",
      trigger: "/compact",
      kind: "command",
      description: "Compact conversation context",
    },
    {
      id: "skill:de-ai-ui",
      trigger: "/de-ai-ui",
      kind: "skill",
      description: "Polish UI craft",
    },
  ];

  it("extracts active slash queries at start or after whitespace, ignoring URLs", () => {
    expect(extractActiveSlashQuery("/", 1)).toEqual({
      start: 0,
      end: 1,
      query: "",
    });
    expect(extractActiveSlashQuery("use /de-ai", 10)).toEqual({
      start: 4,
      end: 10,
      query: "de-ai",
    });
    expect(extractActiveSlashQuery("https://example.com/de-ai", 25)).toBeNull();
    expect(extractActiveSlashQuery("/de-ai now", 10)).toBeNull();
  });

  it("filters items and applies selection cleanly", () => {
    const filtered = filterSlashMenuItems(items, "ui");
    expect(filtered.map((item) => item.trigger)).toEqual(["/de-ai-ui"]);

    const match = extractActiveSlashQuery("please /de", 10);
    expect(match).not.toBeNull();
    if (match) {
      expect(applySlashMenuSelection("please /de", match, items[1])).toEqual({
        nextDraft: "please /de-ai-ui ",
        nextCaret: 17,
      });
    }
  });
});
