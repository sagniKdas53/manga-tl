import { describe, it, expect } from "vitest";
import {
  findModel,
  offeredEfforts,
  stageEfforts,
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

  it("joins a stage's models, without Off when any must reason", () => {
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
    expect(stageEfforts([a, b])).toEqual(["high", "low"]);
  });

  it("finds a model by provider and task", () => {
    const map = { p: { tl: [{ id: "x", name: "X" }] } };
    expect(findModel(map, "p", "tl", "x")?.name).toBe("X");
    expect(findModel(map, "p", "tl", "y")).toBeUndefined();
    expect(findModel(map, "p", "tl", "")).toBeUndefined();
  });
});
