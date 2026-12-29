import { describe, expect, it } from "vitest";
import { deriveSessionTitle } from "./sessionTitle";

describe("deriveSessionTitle", () => {
  it("uses the first line of the message and truncates long titles", () => {
    expect(deriveSessionTitle("  Hello world  \nSecond line", [], "Image")).toBe(
      "Hello world",
    );
    expect(deriveSessionTitle("a".repeat(45), [], "Image")).toBe(
      `${"a".repeat(40)}…`,
    );
    expect(deriveSessionTitle("a".repeat(40), [], "Image")).toBe("a".repeat(40));
  });

  it("falls back to the first image name, then the provided fallback", () => {
    expect(
      deriveSessionTitle("   ", [{ name: "  screenshot.png  " }], "Image"),
    ).toBe("screenshot.png");
    expect(
      deriveSessionTitle("", [{ name: "b".repeat(50) }], "Image"),
    ).toBe(`${"b".repeat(40)}…`);
    expect(deriveSessionTitle("", [{}], "Image")).toBe("Image");
    expect(deriveSessionTitle("", [], "图片")).toBe("图片");
  });
});
