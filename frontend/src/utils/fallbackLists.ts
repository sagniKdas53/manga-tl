import type { Series, SystemSettingsDto } from "../types";
import type { ModelCapability } from "./customModels";

/**
 * Model sync (#441): each stage's ordered "models to try next" list. Separate from the refusal
 * list, which is for declines.
 */
export type FallbackStage = "ocr" | "tl" | "qaLlm" | "qaVlm";

/** A series' or chapter's own lists. A stage left out inherits; [] means none at that level. */
export type FallbackOverrides = Partial<Record<FallbackStage, string[]>>;

export interface FallbackStageInfo {
  stage: FallbackStage;
  /** The list's heading. */
  label: string;
  task: ModelCapability;
  /** The System Settings field holding the list for the stage's provider. */
  settingsKey:
    | "ocrFallbackModels"
    | "tlFallbackModels"
    | "qaLlmFallbackModels"
    | "qaVlmFallbackModels";
  providerKey: "ocrProvider" | "tlProvider" | "qaProvider";
  modelKey: "ocrModel" | "tlModel" | "qaLlmModel" | "qaVlmModel";
}

export const FALLBACK_STAGES: Record<FallbackStage, FallbackStageInfo> = {
  ocr: {
    stage: "ocr",
    label: "OCR models to try next",
    task: "ocr",
    settingsKey: "ocrFallbackModels",
    providerKey: "ocrProvider",
    modelKey: "ocrModel",
  },
  tl: {
    stage: "tl",
    label: "Translation models to try next",
    task: "tl",
    settingsKey: "tlFallbackModels",
    providerKey: "tlProvider",
    modelKey: "tlModel",
  },
  qaLlm: {
    stage: "qaLlm",
    label: "Text QA models to try next",
    task: "qaLLM",
    settingsKey: "qaLlmFallbackModels",
    providerKey: "qaProvider",
    modelKey: "qaLlmModel",
  },
  qaVlm: {
    stage: "qaVlm",
    label: "Vision QA models to try next",
    task: "qaVLM",
    settingsKey: "qaVlmFallbackModels",
    providerKey: "qaProvider",
    modelKey: "qaVlmModel",
  },
};

export const FALLBACK_STAGE_ORDER: FallbackStage[] = [
  "ocr",
  "tl",
  "qaLlm",
  "qaVlm",
];

/** What a stage's list is for, shown under it. */
export const FALLBACK_HELP =
  "When the model fails, is unavailable or has been retired, the next model here is tried. Order is preference.";

/** As stored: stages whose list is null are dropped (they inherit). */
export const cleanFallbackOverrides = (
  value: Partial<Record<FallbackStage, string[] | null>> | null | undefined,
): FallbackOverrides => {
  const out: FallbackOverrides = {};
  for (const stage of FALLBACK_STAGE_ORDER) {
    const list = value?.[stage];
    if (Array.isArray(list)) out[stage] = list;
  }
  return out;
};

/**
 * What a chapter of `series` inherits for each stage: the series' own list, else System Settings'
 * list when the series runs that stage on the global provider (Settings keeps one list per
 * provider, and this dialog only has the global provider's). `fromSeries` marks the series' own,
 * which applies whatever the chapter's provider.
 */
export const inheritedFallbackLists = (
  series: Series | null | undefined,
  settings: SystemSettingsDto | null | undefined,
): {
  lists: FallbackOverrides;
  fromSeries: Partial<Record<FallbackStage, boolean>>;
} => {
  const own = cleanFallbackOverrides(series?.fallbackModels);
  const lists: FallbackOverrides = {};
  const fromSeries: Partial<Record<FallbackStage, boolean>> = {};
  for (const stage of FALLBACK_STAGE_ORDER) {
    const info = FALLBACK_STAGES[stage];
    if (own[stage]) {
      lists[stage] = own[stage];
      fromSeries[stage] = true;
      continue;
    }
    const seriesProvider = series?.[info.providerKey];
    if (!seriesProvider || seriesProvider === settings?.[info.providerKey]) {
      const global = settings?.[info.settingsKey];
      if (global) lists[stage] = global;
    }
  }
  return { lists, fromSeries };
};

/** Settings' lists for its own providers: what a series inherits. */
export const settingsFallbackLists = (
  settings: SystemSettingsDto | null | undefined,
): FallbackOverrides => {
  const lists: FallbackOverrides = {};
  for (const stage of FALLBACK_STAGE_ORDER) {
    const list = settings?.[FALLBACK_STAGES[stage].settingsKey];
    if (list) lists[stage] = list;
  }
  return lists;
};
