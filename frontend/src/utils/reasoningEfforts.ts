import type { ModelEntry, SystemSettingsDto } from "../types";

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
 * of them accepts, highest first. The worker fits the choice to each model it calls: an effort a
 * model lacks moves to the nearest one below it, and a model that must reason is never sent "Off"
 * (it gets its lowest effort), so one model's limits never hide a choice another model takes.
 */
export function stageEfforts(models: (ModelEntry | undefined)[]): string[] {
  const offered = new Set(models.flatMap((m) => offeredEfforts(m)));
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

function catalogModels(
  settings: SystemSettingsDto,
  provider: string,
  task: string,
  ids: (string | undefined)[],
): (ModelEntry | undefined)[] {
  return ids.map((id) =>
    findModel(settings.providerModelsMap, provider, task, id),
  );
}

/** The translation models a job can call: the primary, then its refusal alternates. */
export function translationStageModels(
  settings: SystemSettingsDto,
): (ModelEntry | undefined)[] {
  return catalogModels(settings, settings.tlProvider, "tl", [
    settings.tlModel,
    ...(settings.tlRefusalFallbackModels ?? []),
  ]);
}

/**
 * Whether the backend would treat `model` as usable for `task` when queuing (`has_usable_model`):
 * a real ID that the provider's catalog lists for the task (custom IDs are listed too). An empty
 * catalog is permissive, as on the backend before the catalog loads.
 */
function usableModel(
  map: Record<string, Record<string, ModelEntry[]>> | undefined,
  provider: string,
  task: string,
  model: string | undefined,
): boolean {
  const id = model?.trim() ?? "";
  if (
    !id ||
    id.toLowerCase() === "n/a" ||
    id === "inherit" ||
    id === "default" ||
    id.includes("[ORPHANED]")
  )
    return false;
  if (!map || Object.keys(map).length === 0) return true;
  const wanted = id.toLowerCase();
  const list = map[provider?.trim().toLowerCase() ?? ""]?.[task];
  return !!list?.some((m) => m.id.toLowerCase() === wanted);
}

/**
 * The QA models a job can call under the global QA mode, resolved the way the backend resolves it
 * when queuing: `auto` is vision QA when a vision model is usable, else text QA; an explicit `vlm`
 * or `llm` switches to the other when only the other is usable; `hybrid` uses both.
 */
export function qaStageModels(
  settings: SystemSettingsDto,
): (ModelEntry | undefined)[] {
  const provider = settings.qaProvider;
  const map = settings.providerModelsMap;
  const vlmUsable = usableModel(map, provider, "qaVLM", settings.qaVlmModel);
  const llmUsable = usableModel(map, provider, "qaLLM", settings.qaLlmModel);
  let mode = (settings.qaMode ?? "auto").toLowerCase();
  if (mode === "auto") mode = vlmUsable ? "vlm" : llmUsable ? "llm" : "none";
  // An explicit mode falls back to the other one when only that one is usable, as when queuing.
  else if (mode === "vlm" && !vlmUsable && llmUsable) mode = "llm";
  else if (mode === "llm" && !llmUsable && vlmUsable) mode = "vlm";
  const vision = catalogModels(settings, provider, "qaVLM", [
    settings.qaVlmModel,
    ...(settings.qaVlmFallbackModels ?? []),
  ]);
  const text = catalogModels(settings, provider, "qaLLM", [
    settings.qaLlmModel,
  ]);
  if (mode === "vlm") return vision;
  if (mode === "llm") return text;
  if (mode === "hybrid") return [...text, ...vision];
  return [];
}
