import type { ModelEntry } from "../types";

/**
 * Refusal plan §6: reasoning efforts, highest to lowest, as OpenRouter's `reasoning.effort` and
 * the worker's `services/reasoning.EFFORTS` order them. "" (not listed) is the model's own default:
 * no `reasoning` field is sent, as before the setting existed.
 */
export const REASONING_EFFORTS = [
  "max",
  "xhigh",
  "high",
  "medium",
  "low",
  "minimal",
  "none",
] as const;

export type ReasoningEffort = (typeof REASONING_EFFORTS)[number];

const LABELS: Record<ReasoningEffort, string> = {
  max: "Max",
  xhigh: "Extra high",
  high: "High",
  medium: "Medium",
  low: "Low",
  minimal: "Minimal",
  none: "Off",
};

export function effortLabel(effort: string): string {
  return LABELS[effort as ReasoningEffort] ?? effort;
}

/**
 * The efforts a model accepts, highest first, mirroring the worker's `offered_efforts`: its
 * `supportedEfforts` (every effort when the catalog lists none), never "none" when its reasoning
 * is mandatory. Empty when the model does not reason (`{}`) or nothing is known about it.
 */
export function offeredEfforts(model: ModelEntry | undefined): string[] {
  const reasoning = model?.reasoning;
  if (!reasoning || Object.keys(reasoning).length === 0) return [];
  const listed = reasoning.supportedEfforts;
  let efforts: string[] = Array.isArray(listed)
    ? REASONING_EFFORTS.filter((e) => listed.includes(e))
    : [...REASONING_EFFORTS];
  if (reasoning.mandatory) efforts = efforts.filter((e) => e !== "none");
  return efforts;
}

/**
 * The efforts to offer for a stage whose calls may go to any of `models`: every effort at least one
 * of them accepts, highest first. "Off" is offered only when none of them must reason. The worker
 * moves an effort a model lacks to the nearest one below it, so a union is safe to pick from.
 */
export function stageEfforts(models: (ModelEntry | undefined)[]): string[] {
  const reasoning = models.filter((m) => offeredEfforts(m).length > 0);
  const offered = new Set(reasoning.flatMap((m) => offeredEfforts(m)));
  if (reasoning.some((m) => m?.reasoning?.mandatory)) offered.delete("none");
  return REASONING_EFFORTS.filter((e) => offered.has(e));
}

/** The catalog entry for `model` under `provider` and `task`, if the catalog lists it. */
export function findModel(
  map: Record<string, Record<string, ModelEntry[]>> | undefined,
  provider: string,
  task: string,
  model: string | undefined,
): ModelEntry | undefined {
  if (!model) return undefined;
  return map?.[provider]?.[task]?.find((m) => m.id === model);
}
