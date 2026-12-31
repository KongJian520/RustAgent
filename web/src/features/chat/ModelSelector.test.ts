import { describe, expect, it } from "vitest";
import { filterModelGroups } from "./ModelSelector";
import {
  getReasoningEffortShortKey,
  resolveInitialCustomEffort,
} from "./ReasoningEffortSelector";

const groups = [
  {
    value: "acme",
    label: "Acme Gateway",
    items: [
      {
        value: "acme\u0000fast",
        label: "acme-fast",
        providerId: "acme",
        providerName: "Acme Gateway",
        modelId: "acme-fast",
        modelName: "Acme Fast",
        hasVision: false,
        searchText: "acme gateway acme-fast acme fast",
      },
      {
        value: "acme\u0000vision",
        label: "acme-vision",
        providerId: "acme",
        providerName: "Acme Gateway",
        modelId: "acme-vision",
        modelName: "Acme Vision",
        hasVision: true,
        searchText: "acme gateway acme-vision acme vision",
      },
    ],
  },
  {
    value: "beta",
    label: "Beta Labs",
    items: [
      {
        value: "beta\u0000pro",
        label: "beta-pro",
        providerId: "beta",
        providerName: "Beta Labs",
        modelId: "beta-pro",
        modelName: "Beta Pro",
        hasVision: false,
        searchText: "beta labs beta-pro beta pro",
      },
    ],
  },
];

describe("filterModelGroups", () => {
  it("keeps every group when the query is empty", () => {
    expect(filterModelGroups(groups, "")).toBe(groups);
    expect(filterModelGroups(groups, "   ")).toBe(groups);
  });

  it("matches provider, model id, and model name case-insensitively", () => {
    const byProvider = filterModelGroups(groups, "ACME");
    expect(byProvider).toHaveLength(1);
    expect(byProvider[0]?.items.map((item) => item.modelId)).toEqual([
      "acme-fast",
      "acme-vision",
    ]);

    const byModelId = filterModelGroups(groups, "  BETA-PRO ");
    expect(byModelId).toHaveLength(1);
    expect(byModelId[0]?.items.map((item) => item.modelId)).toEqual([
      "beta-pro",
    ]);

    const byModelName = filterModelGroups(groups, "vision");
    expect(byModelName).toHaveLength(1);
    expect(byModelName[0]?.items.map((item) => item.modelId)).toEqual([
      "acme-vision",
    ]);
  });

  it("drops groups without matching models and returns empty for no match", () => {
    const result = filterModelGroups(groups, "pro");
    expect(result).toHaveLength(1);
    expect(result[0]?.label).toBe("Beta Labs");
    expect(filterModelGroups(groups, "missing-model")).toEqual([]);
  });
});

describe("ReasoningEffortSelector helpers", () => {
  it("falls back to high when no default reasoning effort is configured", () => {
    expect(resolveInitialCustomEffort(null)).toBe("high");
    expect(resolveInitialCustomEffort(undefined)).toBe("high");
  });

  it("uses the configured default reasoning effort when present", () => {
    expect(resolveInitialCustomEffort("medium")).toBe("medium");
    expect(resolveInitialCustomEffort("xhigh")).toBe("xhigh");
  });

  it("maps reasoning effort choices to short i18n keys", () => {
    expect(getReasoningEffortShortKey("default")).toBe(
      "reasoningEffortShortDefault",
    );
    expect(getReasoningEffortShortKey("high")).toBe(
      "reasoningEffortShortHigh",
    );
  });
});
