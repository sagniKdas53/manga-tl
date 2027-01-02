import { describe, expect, it } from "vitest";
import {
  modelNote,
  syncChanges,
  type ModelSyncStatus,
} from "../../utils/modelSync";
import { inheritedFallbackLists } from "../../utils/fallbackLists";
import type { Series, SystemSettingsDto } from "../../types";

const status: ModelSyncStatus = {
  catalogRefresh: null,
  lastCheck: null,
  live: {},
  retireAfterHours: 48,
  models: [
    {
      provider: "openrouter",
      model: "gone/soon",
      missingSince: "2026-12-16T00:00:00Z",
      retiresAt: "2026-12-18T00:00:00Z",
      retiredAt: null,
      custom: false,
      uses: [],
    },
    {
      provider: "openrouter",
      model: "gone/now",
      missingSince: "2026-12-14T00:00:00Z",
      retiresAt: null,
      retiredAt: "2026-12-16T00:00:00Z",
      custom: false,
      uses: [],
    },
    {
      provider: "openrouter",
      model: "my/custom",
      missingSince: "2026-12-14T00:00:00Z",
      retiresAt: "2026-12-16T00:00:00Z",
      retiredAt: null,
      custom: true,
      uses: [],
    },
  ],
};

describe("modelNote", () => {
  it("badges missing, retired and custom models on their provider only", () => {
    expect(modelNote(status, "openrouter", "gone/soon")?.label).toBe(
      "Not listed",
    );
    expect(modelNote(status, "OpenRouter", "gone/soon")?.color).toBe("warning");
    expect(modelNote(status, "openrouter", "gone/now")).toMatchObject({
      label: "Retired",
      color: "error",
    });
    expect(modelNote(status, "openrouter", "my/custom")?.color).toBe("default");
    expect(modelNote(status, "nvidia", "gone/now")).toBeNull();
    expect(modelNote(status, "openrouter", "listed/model")).toBeNull();
    expect(modelNote(null, "openrouter", "gone/now")).toBeNull();
  });
});

describe("inheritedFallbackLists", () => {
  const settings = {
    ocrProvider: "openrouter",
    tlProvider: "openrouter",
    qaProvider: "openrouter",
    ocrFallbackModels: ["g-ocr"],
    tlFallbackModels: ["g-tl"],
    qaLlmFallbackModels: [],
    qaVlmFallbackModels: ["g-vlm"],
  } as unknown as SystemSettingsDto;

  it("takes the series' own lists, else Settings' under the same provider", () => {
    const series = {
      tlProvider: "gemini",
      qaProvider: "openrouter",
      fallbackModels: { qaVlm: ["s-vlm"], ocr: null },
    } as unknown as Series;
    const { lists, fromSeries } = inheritedFallbackLists(series, settings);
    expect(lists).toEqual({ ocr: ["g-ocr"], qaLlm: [], qaVlm: ["s-vlm"] });
    expect(fromSeries).toEqual({ qaVlm: true });
  });

  it("inherits every Settings list without a series", () => {
    expect(inheritedFallbackLists(null, settings).lists).toEqual({
      ocr: ["g-ocr"],
      tl: ["g-tl"],
      qaLlm: [],
      qaVlm: ["g-vlm"],
    });
  });
});

describe("syncChanges", () => {
  const use = {
    scope: "settings" as const,
    name: "Settings",
    field: "tlModel",
    label: "translation model",
  };
  it("says what a check changed, and nothing when it changed nothing", () => {
    expect(syncChanges(null)).toBeNull();
    expect(syncChanges({ actions: [], filled: [] })).toBeNull();
    expect(
      syncChanges({
        actions: [
          { kind: "promoted", model: "a", use },
          { kind: "removed", model: "a", use },
          { kind: "removed", model: "a", use },
          { kind: "needsModel", model: "b", use },
        ],
        filled: [{ provider: "openrouter", models: ["c"], use }],
      }),
    ).toBe(
      "1 model replaced, 1 empty list filled, 2 fallbacks removed, 1 model for you to pick",
    );
  });
});
