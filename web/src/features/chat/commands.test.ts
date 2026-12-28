import { describe, expect, it } from "vitest";
import { parseComposerCommand } from "./commands";

describe("parseComposerCommand", () => {
  it("recognizes exactly /compact after trimming surrounding whitespace", () => {
    expect(parseComposerCommand("/compact")).toBe("compact");
    expect(parseComposerCommand("  /compact\n")).toBe("compact");
    expect(parseComposerCommand("\t/compact  ")).toBe("compact");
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
