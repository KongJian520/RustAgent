import { describe, expect, it } from "vitest";
import { mergeRestoredDraft } from "./MessageQueueBar";

describe("mergeRestoredDraft", () => {
  it("restores a single withdrawn message into an empty draft", () => {
    expect(mergeRestoredDraft("", ["second prompt"])).toBe("second prompt");
  });

  it("joins multiple withdrawn messages in FIFO order and preserves existing draft", () => {
    expect(
      mergeRestoredDraft("typing something new", ["first queued", "second queued"]),
    ).toBe("first queued\n\nsecond queued\n\ntyping something new");
  });

  it("ignores blank restored entries without altering existing draft", () => {
    expect(mergeRestoredDraft("keep me", ["   ", ""])).toBe("keep me");
  });
});
