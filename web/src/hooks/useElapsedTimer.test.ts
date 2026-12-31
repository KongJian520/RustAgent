import { describe, expect, it } from "vitest";
import { formatElapsedMs } from "./useElapsedTimer";

describe("formatElapsedMs", () => {
  it("formats sub-minute durations with one decimal place", () => {
    expect(formatElapsedMs(0)).toBe("0.0s");
    expect(formatElapsedMs(450)).toBe("0.5s");
    expect(formatElapsedMs(12_340)).toBe("12.3s");
  });

  it("formats minute-plus durations as minutes and padded seconds", () => {
    expect(formatElapsedMs(60_000)).toBe("1m 00s");
    expect(formatElapsedMs(68_500)).toBe("1m 08s");
    expect(formatElapsedMs(125_000)).toBe("2m 05s");
  });

  it("clamps negative inputs to 0.0s", () => {
    expect(formatElapsedMs(-100)).toBe("0.0s");
  });
});
