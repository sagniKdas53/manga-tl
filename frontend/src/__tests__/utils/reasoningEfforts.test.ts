import { describe, it, expect } from "vitest";
import type { SystemSettingsDto } from "../../types";
import {
  findModel,
  offeredEfforts,
  qaStageModels,
  stageEfforts,
  translationStageModels,
} from "../../utils/reasoningEfforts";

describe("reasoning efforts", () => {
  it("offers nothing for an unknown model or one that does not reason", () => {
    expect(offeredEfforts(undefined)).toEqual([]);
    expect(offeredEfforts({ id: "a", name: "a" })).toEqual([]);
    expect(offeredEfforts({ id: "a", name: "a", reasoning: {} })).toEqual([]);
  });

  it("orders the listed efforts highest first and drops Off when mandatory", () => {
    const model = {
      id: "a",
      name: "a",
      reasoning: { mandatory: true, supportedEfforts: ["low", "none", "high"] },
    };
    expect(offeredEfforts(model)).toEqual(["high", "low"]);
  });

  it("offers every effort when the catalog lists none", () => {
    expect(
      offeredEfforts({ id: "a", name: "a", reasoning: { mandatory: false } }),
    ).toEqual(["max", "xhigh", "high", "medium", "low", "minimal", "none"]);
  });

  it("joins a stage's models; the worker fits the choice to each", () => {
    const a = {
      id: "a",
      name: "a",
      reasoning: { supportedEfforts: ["low", "none"] },
    };
    const b = {
      id: "b",
      name: "b",
      reasoning: { mandatory: true, supportedEfforts: ["high"] },
    };
    expect(stageEfforts([a, undefined])).toEqual(["low", "none"]);
    // b never gets "Off" from the worker; a still may.
    expect(stageEfforts([a, b])).toEqual(["high", "low", "none"]);
  });

  it("finds a model by provider and task", () => {
    const map = { p: { tl: [{ id: "x", name: "X" }] } };
    expect(findModel(map, "p", "tl", "x")?.name).toBe("X");
    expect(findModel(map, "p", "tl", "y")).toBeUndefined();
    expect(findModel(map, "p", "tl", "")).toBeUndefined();
  });

  const base = {
    ocrVlmModelList: [],
    tlLlmModelList: [],
    qaLlmModelList: [],
    qaVlmModelList: [],
    ocrProvider: "p",
    ocrModel: "",
    tlProvider: "p",
    tlModel: "t1",
    tlRefusalFallbackModels: ["t2"],
    qaProvider: "p",
    qaLlmModel: "l1",
    qaVlmModel: "v1",
    qaVlmFallbackModels: ["v2"],
    providerModelsMap: {
      p: {
        tl: [
          { id: "t1", name: "t1" },
          { id: "t2", name: "t2" },
        ],
        qaLLM: [{ id: "l1", name: "l1" }],
        qaVLM: [
          { id: "v1", name: "v1" },
          { id: "v2", name: "v2" },
        ],
      },
    },
  } as SystemSettingsDto;
  const ids = (models: ({ id: string } | undefined)[]) =>
    models.map((m) => m?.id);

  it("lists the translation primary and its alternates", () => {
    expect(ids(translationStageModels(base))).toEqual(["t1", "t2"]);
  });

  it("resolves the QA models the way the backend resolves the mode", () => {
    expect(ids(qaStageModels({ ...base, qaMode: "auto" }))).toEqual([
      "v1",
      "v2",
    ]);
    expect(
      ids(qaStageModels({ ...base, qaMode: "auto", qaVlmModel: "" })),
    ).toEqual(["l1"]);
    expect(ids(qaStageModels({ ...base, qaMode: "llm" }))).toEqual(["l1"]);
    expect(ids(qaStageModels({ ...base, qaMode: "hybrid" }))).toEqual([
      "l1",
      "v1",
      "v2",
    ]);
    expect(qaStageModels({ ...base, qaMode: "none" })).toEqual([]);
  });

  it("falls an explicit QA mode back to the other when only that one is usable", () => {
    expect(
      ids(qaStageModels({ ...base, qaMode: "vlm", qaVlmModel: "" })),
    ).toEqual(["l1"]);
    expect(
      ids(qaStageModels({ ...base, qaMode: "llm", qaLlmModel: "" })),
    ).toEqual(["v1", "v2"]);
    // Neither usable: the explicit mode stays, as the backend keeps it.
    expect(
      ids(
        qaStageModels({
          ...base,
          qaMode: "vlm",
          qaVlmModel: "",
          qaLlmModel: "",
        }),
      ),
    ).toEqual([undefined, "v2"]);
  });

  it("counts a QA model usable only when the catalog lists it", () => {
    // A stale vision ID the catalog no longer lists: auto runs text QA, as the backend does.
    expect(
      ids(qaStageModels({ ...base, qaMode: "auto", qaVlmModel: "gone" })),
    ).toEqual(["l1"]);
    expect(
      ids(qaStageModels({ ...base, qaMode: "vlm", qaVlmModel: "gone" })),
    ).toEqual(["l1"]);
    // Placeholders never count, and IDs match without regard to case.
    expect(
      ids(qaStageModels({ ...base, qaMode: "auto", qaVlmModel: "default" })),
    ).toEqual(["l1"]);
    expect(
      ids(qaStageModels({ ...base, qaMode: "auto", qaVlmModel: "V1" })),
    ).toEqual([undefined, "v2"]);
    // An empty catalog is permissive, like the backend before its catalog loads.
    expect(
      ids(
        qaStageModels({
          ...base,
          qaMode: "auto",
          qaVlmModel: "gone",
          providerModelsMap: {},
        }),
      ),
    ).toEqual([undefined, undefined]);
  });
});
