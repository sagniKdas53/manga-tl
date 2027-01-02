import React from "react";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import Typography from "@mui/material/Typography";
import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import type { CustomModel, ModelEntry, SystemSettingsDto } from "../types";
import { CLEANUP_MODE_OPTIONS } from "../utils/cleanupModes";
import {
  catalogModels,
  firstModel,
  type ModelCapability,
} from "../utils/customModels";
import CustomModelDialog, {
  type CustomModelRequest,
} from "./CustomModelDialog";
import ModelChain from "./settings/ModelChain";
import { NumberRow, SelectRow, SwitchRow } from "./settings/SettingRow";
import {
  FALLBACK_STAGE_ORDER,
  FALLBACK_STAGES,
  type FallbackOverrides,
  type FallbackStage,
} from "../utils/fallbackLists";
import { modelNote, useModelSyncStatus } from "../utils/modelSync";
import { QA_MODE_OPTIONS, qaOffReason } from "../utils/qaModes";

const TABS = [
  { id: "ocr", label: "OCR and cleanup" },
  { id: "tl", label: "Translation" },
  { id: "qa", label: "Quality check" },
] as const;
type TabId = (typeof TABS)[number]["id"];

/** Each override counted under the tab it is changed on. */
const changesPerTab = (v: ModelOverridesValue): Record<TabId, number> => {
  const count = (...set: boolean[]) => set.filter(Boolean).length;
  return {
    ocr: count(
      v.ocrProvider !== "",
      v.ocrModel !== "",
      v.fallbackModels.ocr !== undefined,
      v.ocrMergeThreshold !== null,
      v.ocrTextAngle !== null,
      v.cleanupMode !== "",
      v.cleanupHaloGrow !== null,
    ),
    tl: count(
      v.tlProvider !== "",
      v.tlModel !== "",
      v.fallbackModels.tl !== undefined,
      v.tlRefusalFallbackModels !== null,
      v.routingStrategy !== "",
      v.useFallbackModels !== null,
    ),
    qa: count(
      v.qaProvider !== "",
      v.qaLlmModel !== "",
      v.qaVlmModel !== "",
      v.fallbackModels.qaLlm !== undefined,
      v.fallbackModels.qaVlm !== undefined,
      v.qaMode !== "",
    ),
  };
};

/**
 * Editable model override values. An empty string (or null for
 * useFallbackModels) means the field is inherited, not overridden.
 */
export interface ModelOverridesValue {
  ocrProvider: string;
  ocrModel: string;
  tlProvider: string;
  tlModel: string;
  qaProvider: string;
  qaLlmModel: string;
  qaVlmModel: string;
  qaMode: string;
  routingStrategy: string;
  useFallbackModels: boolean | null;
  /** Cleanup reconstruction mode (`utils/cleanupModes`); "" inherits. */
  cleanupMode: string;
  /** OCR grouping threshold, in characters of white space; null inherits. */
  ocrMergeThreshold: number | null;
  /** E2: set tilted text at its angle on OCR; null inherits. */
  ocrTextAngle: boolean | null;
  /** Cleanup erases the outline or glow round lettering on art; null inherits. */
  cleanupHaloGrow: boolean | null;
  /**
   * Refusal plan §4: models to try when a model refuses, in order. null inherits the parent's
   * list; [] means none.
   */
  tlRefusalFallbackModels: string[] | null;
  /**
   * Model sync (#441): own "models to try next" lists per stage. A stage left out inherits; []
   * means none.
   */
  fallbackModels: FallbackOverrides;
}

/**
 * Values inherited from the parent scope (e.g. series-level overrides falling
 * back to the global settings). They are displayed when a field is not
 * overridden.
 */
export interface InheritedModelSettings {
  ocrProvider?: string;
  ocrModel?: string;
  tlProvider?: string;
  tlModel?: string;
  qaProvider?: string;
  qaLlmModel?: string;
  qaVlmModel?: string;
  qaMode?: string;
  routingStrategy?: string;
  cleanupMode?: string;
  ocrMergeThreshold?: number | null;
  /** Resolved inherited text-angle switch (series override ?? global setting). */
  ocrTextAngle?: boolean;
  /** Resolved inherited halo switch (series override ?? global setting). */
  cleanupHaloGrow?: boolean;
  /** Resolved inherited fallback toggle (series override ?? global setting). */
  useFallbackModels?: boolean;
  /**
   * The parent's resolved refusal list for the inherited translation provider (series list ??
   * System Settings). Only shown while the translation provider is the inherited one.
   */
  tlRefusalFallbackModels?: string[];
  /**
   * The inherited list is a series' own. The backend applies it whatever the chapter's
   * translation provider, unlike System Settings' list, which belongs to one provider.
   */
  tlRefusalFallbackModelsFromSeries?: boolean;
  /**
   * The parent's resolved fallback lists per stage (series list ?? System Settings' list for the
   * inherited provider). A stage left out is unknown here (another provider's Settings list).
   */
  fallbackModels?: FallbackOverrides;
  /** Stages whose inherited list is a series' own, which applies whatever the provider. */
  fallbackModelsFromSeries?: Partial<Record<FallbackStage, boolean>>;
}

interface ModelOverridesAccordionProps {
  value: ModelOverridesValue;
  onChange: <K extends keyof ModelOverridesValue>(
    field: K,
    fieldValue: ModelOverridesValue[K],
  ) => void;
  settings: SystemSettingsDto | null;
  inherited: InheritedModelSettings;
  expanded: boolean;
  onToggle: () => void;
  /**
   * When true (default), the QA LLM/VLM model dropdowns are disabled based on
   * the resolved QA mode (override || inherited). Pass false to only consider
   * the local override value.
   */
  useResolvedQaModeForDisable?: boolean;
  /** Needed to register a custom model ID ("Custom model ID…" in any model list). */
  token?: string;
  /**
   * Show the refusal-list row (default true). Archive import hides it: an imported chapter
   * inherits the series' list and can set its own afterwards.
   */
  showRefusalList?: boolean;
  /** Show the four "models to try next" lists (default true). Archive import hides them too. */
  showFallbackLists?: boolean;
}

/**
 * A series' or chapter's own models and processing settings, in the Create/Edit dialogs and the
 * archive import. Every field shows the value in force; one that is set here is bold and has a
 * reset button that goes back to the inherited value (System Settings, then series, then chapter).
 *
 * A stage's model and its fallbacks are one ranked list, as in System Settings, though each is
 * inherited on its own: changing only the order below the first leaves the model inherited, and
 * picking another first model leaves the fallbacks inherited.
 */
const ModelOverridesAccordion: React.FC<ModelOverridesAccordionProps> = ({
  value,
  onChange,
  settings,
  inherited,
  expanded,
  onToggle,
  useResolvedQaModeForDisable = true,
  token,
  showRefusalList = true,
  showFallbackLists = true,
}) => {
  const [tab, setTab] = React.useState<TabId>("ocr");
  const [customRequest, setCustomRequest] =
    React.useState<CustomModelRequest | null>(null);
  // Custom IDs registered from this dialog: `settings` was fetched before them, so the model lists
  // would call them "not in the catalog" until the next load.
  const [registered, setRegistered] = React.useState<CustomModel[]>([]);
  // Badges for models a provider no longer lists; fetched once the accordion is opened.
  const { status: syncStatus } = useModelSyncStatus(
    token,
    expanded && showFallbackLists,
  );

  const providers = settings?.activeProviders || [];
  const ocrProviders = settings?.activeOcrProviders || [];

  const stageModels = (
    stage: FallbackStage,
    provider: string,
  ): ModelEntry[] => {
    const { task } = FALLBACK_STAGES[stage];
    const legacy = {
      ocr: settings?.ocrVlmModelList,
      tl: settings?.tlLlmModelList,
      qaLlm: settings?.qaLlmModelList,
      qaVlm: settings?.qaVlmModelList,
    }[stage];
    const catalog = catalogModels(settings, provider, task, legacy);
    return [
      ...catalog,
      ...registered
        .filter(
          (m) =>
            m.provider === provider &&
            m.task === task &&
            !catalog.some((entry) => entry.id === m.id),
        )
        .map((m) => ({ id: m.id, name: m.id, custom: true })),
    ];
  };

  const addCustom = (provider: string, task: ModelCapability) =>
    provider && provider !== "local"
      ? (add: (id: string) => void, typed: string) =>
          setCustomRequest({ provider, task, apply: add, typed })
      : undefined;

  const inheritedProvider = (stage: FallbackStage) => {
    const key = FALLBACK_STAGES[stage].providerKey;
    return inherited[key] || settings?.[key] || "openrouter";
  };
  const effectiveProvider = (stage: FallbackStage) =>
    value[FALLBACK_STAGES[stage].providerKey] || inheritedProvider(stage);

  const setStageList = (
    stages: readonly FallbackStage[],
    next: string[] | undefined,
  ) => {
    const copy: FallbackOverrides = { ...value.fallbackModels };
    for (const stage of stages) {
      if (next === undefined) delete copy[stage];
      else copy[stage] = next;
    }
    onChange("fallbackModels", copy);
  };

  const handleProviderChange = (
    field: "ocrProvider" | "tlProvider" | "qaProvider",
    provider: string,
  ) => {
    onChange(field, provider);
    const stages = FALLBACK_STAGE_ORDER.filter(
      (stage) => FALLBACK_STAGES[stage].providerKey === field,
    );
    for (const stage of stages)
      onChange(
        FALLBACK_STAGES[stage].modelKey,
        provider === "" ? "" : firstModel(stageModels(stage, provider)),
      );
    // A list set here names the old provider's models.
    if (stages.some((stage) => value.fallbackModels[stage] !== undefined))
      setStageList(stages, undefined);
  };

  /** A stage's models in force here, as one ranked list. */
  const stageChain = (
    stage: FallbackStage,
    title: string,
    help: string,
    extra: { withProvider?: boolean; offReason?: string | null } = {},
  ) => {
    const info = FALLBACK_STAGES[stage];
    const withProvider = extra.withProvider !== false;
    const provider = effectiveProvider(stage);
    const options = stageModels(stage, provider);
    const own = value.fallbackModels[stage];
    // System Settings' list belongs to one provider; a series' own list applies to any.
    const inheritedList =
      inherited.fallbackModelsFromSeries?.[stage] ||
      provider === inheritedProvider(stage)
        ? inherited.fallbackModels?.[stage]
        : undefined;
    const primary =
      value[info.modelKey] ||
      inherited[info.modelKey] ||
      (stage === "ocr" ? settings?.localOcrModel || "" : "");
    const list = showFallbackLists ? (own ?? inheritedList) : [];
    const shown = [primary, ...(list ?? [])].filter(
      (id, i, all) => id && all.indexOf(id) === i,
    );
    const overridden =
      value[info.modelKey] !== "" ||
      own !== undefined ||
      (withProvider && value[info.providerKey] !== "");
    const fallbacksOn =
      value.useFallbackModels ?? inherited.useFallbackModels !== false;
    return (
      <ModelChain
        title={title}
        help={help}
        value={shown}
        required
        single={!showFallbackLists}
        options={options}
        provider={
          withProvider
            ? {
                label: `${title} provider`,
                value: provider,
                options: stage === "ocr" ? ocrProviders : providers,
                onChange: (next) =>
                  handleProviderChange(info.providerKey, next),
              }
            : undefined
        }
        offReason={extra.offReason}
        backupsOff={!fallbacksOn}
        footnote={
          showFallbackLists && list === undefined
            ? `Then the ${provider} list from System Settings.`
            : undefined
        }
        onAddCustom={addCustom(provider, info.task)}
        noteFor={(id) => modelNote(syncStatus, provider, id)}
        onReset={
          overridden
            ? () => {
                if (withProvider) onChange(info.providerKey, "");
                onChange(info.modelKey, "");
                setStageList([stage], undefined);
              }
            : undefined
        }
        onChange={(next) => {
          if (next[0] !== shown[0]) onChange(info.modelKey, next[0] ?? "");
          const rest = next.slice(1);
          const before = shown.slice(1);
          const same =
            rest.length === before.length &&
            rest.every((id, i) => id === before[i]);
          if (showFallbackLists && !same) setStageList([stage], rest);
        }}
      />
    );
  };

  const changes = changesPerTab(value);
  const changed = changes.ocr + changes.tl + changes.qa;

  const cleanupMode =
    value.cleanupMode ||
    inherited.cleanupMode ||
    settings?.cleanupMode ||
    "auto";
  const resolvedQaMode = value.qaMode || inherited.qaMode || "auto";
  const qaModeForOff = useResolvedQaModeForDisable
    ? resolvedQaMode
    : value.qaMode;

  // System Settings' refusal list belongs to its translation provider; under another provider the
  // backend uses that provider's saved list, which this dialog does not have. A series' own list
  // applies whatever the provider (`resolve_tl_refusal_list`: chapter, then series, first).
  const tlProvider = effectiveProvider("tl");
  const inheritedRefusal =
    inherited.tlRefusalFallbackModelsFromSeries ||
    tlProvider === inheritedProvider("tl")
      ? inherited.tlRefusalFallbackModels
      : undefined;
  const refusal = value.tlRefusalFallbackModels ?? inheritedRefusal;

  const reset = <K extends keyof ModelOverridesValue>(
    field: K,
    unset: ModelOverridesValue[K],
  ) => (value[field] === unset ? undefined : () => onChange(field, unset));

  return (
    <Accordion
      expanded={expanded}
      onChange={onToggle}
      variant="outlined"
      disableGutters
      sx={{ mt: 2, "&::before": { display: "none" } }}
    >
      <AccordionSummary expandIcon={<ExpandMoreIcon />}>
        <Box>
          <Typography
            variant="body2"
            sx={{ fontWeight: 600 }}
          >
            Models and processing
          </Typography>
          <Typography
            variant="caption"
            sx={{ color: "text.secondary" }}
          >
            {changed === 0 ? "All inherited" : `${changed} set here`}
          </Typography>
        </Box>
      </AccordionSummary>
      <AccordionDetails sx={{ p: 0 }}>
        <Tabs
          value={tab}
          onChange={(_, next: TabId) => setTab(next)}
          variant="scrollable"
          allowScrollButtonsMobile
          aria-label="Models and processing sections"
          sx={{ borderTop: 1, borderBottom: 1, borderColor: "divider" }}
        >
          {TABS.map((t) => (
            <Tab
              key={t.id}
              value={t.id}
              id={`overrides-tab-${t.id}`}
              aria-controls={`overrides-panel-${t.id}`}
              label={
                changes[t.id] > 0 ? `${t.label} (${changes[t.id]})` : t.label
              }
              sx={{ textTransform: "none" }}
            />
          ))}
        </Tabs>
        <Box
          role="tabpanel"
          id={`overrides-panel-${tab}`}
          aria-labelledby={`overrides-tab-${tab}`}
          sx={{ p: 2, display: "flex", flexDirection: "column", gap: 2 }}
        >
          {tab === "ocr" && (
            <>
              {stageChain(
                "ocr",
                "OCR",
                "Finds and reads the text on a page. The next model takes over when the first fails.",
              )}
              <Box>
                <NumberRow
                  label="Grouping distance"
                  help="Joins pieces of text closer than this many characters into one region. Higher joins more."
                  value={
                    value.ocrMergeThreshold ??
                    inherited.ocrMergeThreshold ??
                    settings?.ocrMergeThreshold ??
                    0.35
                  }
                  min={0.05}
                  max={3}
                  step={0.05}
                  onChange={(v) => onChange("ocrMergeThreshold", v)}
                  onReset={reset("ocrMergeThreshold", null)}
                />
                <SwitchRow
                  label="Turn text to match tilted lines"
                  checked={
                    value.ocrTextAngle ??
                    inherited.ocrTextAngle ??
                    settings?.ocrTextAngle ??
                    true
                  }
                  onChange={(v) => onChange("ocrTextAngle", v)}
                  onReset={reset("ocrTextAngle", null)}
                />
                <SelectRow
                  label="Cleanup"
                  help="How the art under erased lettering is rebuilt."
                  value={cleanupMode}
                  options={CLEANUP_MODE_OPTIONS}
                  onChange={(v) => onChange("cleanupMode", v)}
                  onReset={reset("cleanupMode", "")}
                />
                <SwitchRow
                  label="Erase text outlines"
                  help="Also erases the outline or glow around lettering on art."
                  disabled={cleanupMode === "off"}
                  checked={
                    value.cleanupHaloGrow ??
                    inherited.cleanupHaloGrow ??
                    settings?.cleanupHaloGrow ??
                    true
                  }
                  onChange={(v) => onChange("cleanupHaloGrow", v)}
                  onReset={reset("cleanupHaloGrow", null)}
                />
              </Box>
            </>
          )}
          {tab === "tl" && (
            <>
              {stageChain(
                "tl",
                "Translation",
                "The first model translates; the next one takes over when it fails or is withdrawn.",
              )}
              {showRefusalList && (
                <ModelChain
                  title="If a model refuses"
                  help="When a model declines a line, the first one here that differs from it is asked instead."
                  value={refusal ?? []}
                  options={stageModels("tl", tlProvider)}
                  emptyText={
                    refusal === undefined
                      ? `The ${tlProvider} list from System Settings.`
                      : "None. The same model is asked once more, without context."
                  }
                  onAddCustom={addCustom(tlProvider, "tl")}
                  noteFor={(id) => modelNote(syncStatus, tlProvider, id)}
                  onReset={reset("tlRefusalFallbackModels", null)}
                  onChange={(next) => onChange("tlRefusalFallbackModels", next)}
                />
              )}
              <Box>
                <SwitchRow
                  label="Use fallback models"
                  help="For every stage. Off: only the first model of each list is used."
                  checked={
                    value.useFallbackModels ??
                    inherited.useFallbackModels !== false
                  }
                  onChange={(v) => onChange("useFallbackModels", v)}
                  onReset={reset("useFallbackModels", null)}
                />
                <SelectRow
                  label="OpenRouter prefers"
                  help="Which host OpenRouter sends a request to when several offer the same model."
                  value={
                    value.routingStrategy ||
                    inherited.routingStrategy ||
                    "lowest-cost"
                  }
                  options={[
                    { value: "lowest-cost", label: "Lowest cost" },
                    { value: "highest-throughput", label: "Highest speed" },
                  ]}
                  onChange={(v) => onChange("routingStrategy", v)}
                  onReset={reset("routingStrategy", "")}
                />
              </Box>
            </>
          )}
          {tab === "qa" && (
            <>
              <Box>
                <SelectRow
                  label="Check translations with"
                  help="Automatic uses vision when a vision model is set, otherwise text."
                  value={resolvedQaMode}
                  options={QA_MODE_OPTIONS}
                  onChange={(v) => onChange("qaMode", v)}
                  onReset={reset("qaMode", "")}
                />
                <SelectRow
                  label="Quality check provider"
                  value={
                    providers.includes(effectiveProvider("qaLlm"))
                      ? effectiveProvider("qaLlm")
                      : ""
                  }
                  options={providers.map((p) => ({ value: p, label: p }))}
                  onChange={(v) => handleProviderChange("qaProvider", v)}
                  onReset={
                    value.qaProvider === ""
                      ? undefined
                      : () => handleProviderChange("qaProvider", "")
                  }
                />
              </Box>
              {stageChain(
                "qaLlm",
                "Text check",
                "Reads the original and the translation.",
                {
                  withProvider: false,
                  offReason: qaOffReason(qaModeForOff, "llm"),
                },
              )}
              {stageChain(
                "qaVlm",
                "Vision check",
                "Looks at the finished page. The next model is asked only about the regions the first one gave no answer for.",
                {
                  withProvider: false,
                  offReason: qaOffReason(qaModeForOff, "vlm"),
                },
              )}
            </>
          )}
        </Box>
      </AccordionDetails>
      <CustomModelDialog
        request={customRequest}
        onClose={() => setCustomRequest(null)}
        token={token}
        onRegistered={setRegistered}
      />
    </Accordion>
  );
};

export default ModelOverridesAccordion;
