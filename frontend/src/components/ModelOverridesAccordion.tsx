import React from "react";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import FormControl from "@mui/material/FormControl";
import IconButton from "@mui/material/IconButton";
import InputLabel from "@mui/material/InputLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import CloseIcon from "@mui/icons-material/Close";
import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import type { CustomModel, ModelEntry, SystemSettingsDto } from "../types";
import { CLEANUP_MODE_OPTIONS } from "../utils/cleanupModes";
import {
  CUSTOM_MODEL_VALUE,
  type ModelCapability,
} from "../utils/customModels";
import CustomModelDialog, {
  type CustomModelRequest,
} from "./CustomModelDialog";
import { renderModelOptions } from "./modelOptions";
import OrderedModelList from "./OrderedModelList";
import {
  FALLBACK_HELP,
  FALLBACK_STAGE_ORDER,
  FALLBACK_STAGES,
  type FallbackOverrides,
  type FallbackStage,
} from "../utils/fallbackLists";
import { modelNote, useModelSyncStatus } from "../utils/modelSync";

const QA_MODES = ["auto", "llm", "vlm", "hybrid", "none"];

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
  ocrModelLabel?: string;
  tlModelLabel?: string;
  localOcrModelLabel?: string;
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

const isCapabilityMissing = (
  providerMap: SystemSettingsDto["providerModelsMap"] | undefined,
  provider: string,
  capability: "ocr" | "tl" | "qaLLM" | "qaVLM",
  legacyList: string[] | undefined,
) => {
  if (providerMap) {
    const models = providerMap[provider]?.[capability];
    return !models || models.length === 0;
  }
  return !legacyList || legacyList.length === 0;
};

const fieldBoxSx = {
  display: "flex",
  alignItems: "flex-start",
  gap: 0.5,
  minWidth: 0,
} as const;

/** A group heading across both columns, styled like System Settings' section labels. */
const groupHeadingSx = {
  gridColumn: "1 / -1",
  color: "text.disabled",
  display: "block",
  lineHeight: 1.5,
} as const;

/**
 * Renders the Model Overrides accordion in the Edit Chapter or Series dialogs.
 *
 * -------------------------------------------------------------------------------------
 * MODEL INHERITANCE LOGIC & CAPABILITY CHECKING:
 * - This component manages the state for chapter/series overrides.
 * - Missing capabilities (e.g. `isCapabilityMissing` for `qaVLM`) will disable the
 *   relevant dropdown and force the value to "N/A (Capability Missing)".
 * - Inheritance operates strictly Global -> Series -> Chapter.
 * -------------------------------------------------------------------------------------
 *
 * The frontend receives provider capabilities via `providerModelsMap`.
 * - For a given provider (e.g. 'openai'), `providerModelsMap['openai'].qaVLM`
 *   contains the list of vision models.
 * - If the backend does not provide `providerModelsMap` (legacy) or completely omits a capability array,
 *   it falls back to checking legacy specific lists like `settings?.qaVlmModelList`.
 *
 * This ensures that modern backend configurations take precedence and capabilities missing from
 *
 * QA Mode Routing Logic:
 * - When `qaMode` is "auto", the backend intelligently routes to VLM if available.
 * - If VLM is not available for the selected provider (e.g., Neurometric), it gracefully falls back to LLM.
 * - This prevents failures and future-proofs against providers that only offer one type of model.
 */
const ModelOverridesAccordion: React.FC<ModelOverridesAccordionProps> = ({
  value,
  onChange,
  settings,
  inherited,
  expanded,
  onToggle,
  ocrModelLabel = "OCR VLM Model",
  tlModelLabel = "TL LLM Model",
  localOcrModelLabel = "Local Worker Model",
  useResolvedQaModeForDisable = true,
  token,
  showRefusalList = true,
  showFallbackLists = true,
}) => {
  const [customRequest, setCustomRequest] =
    React.useState<CustomModelRequest | null>(null);
  // Custom IDs registered from this dialog: `settings` was fetched before them, so the model lists
  // would call them "not in the catalog" until the next load.
  const [registered, setRegistered] = React.useState<CustomModel[]>([]);
  const withRegistered = (
    provider: string,
    task: ModelCapability,
    catalog: ModelEntry[],
  ): ModelEntry[] => [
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

  /** A model Select's change: a model, or "Custom model ID…", which asks for one first. */
  const pickModel = (
    field: "ocrModel" | "tlModel" | "qaLlmModel" | "qaVlmModel",
    provider: string,
    task: ModelCapability,
    picked: string,
  ) => {
    if (picked === CUSTOM_MODEL_VALUE) {
      setCustomRequest({
        provider,
        task,
        apply: (id) => onChange(field, id),
      });
    } else {
      onChange(field, picked);
    }
  };

  const getFirstValidModel = (
    provider: string,
    capability: "ocr" | "tl" | "qaLLM" | "qaVLM",
    legacyList: string[] | undefined,
  ) => {
    if (settings?.providerModelsMap) {
      const models = settings.providerModelsMap[provider]?.[capability];
      if (models && models.length > 0) return models[0].id;
      return null;
    }
    if (legacyList && legacyList.length > 0) return legacyList[0];
    return null;
  };

  const handleProviderChange = (
    field: "ocrProvider" | "tlProvider" | "qaProvider",
    value: string,
  ) => {
    onChange(field, value);

    if (value === "") {
      if (field === "ocrProvider") onChange("ocrModel", "");
      if (field === "tlProvider") onChange("tlModel", "");
      if (field === "qaProvider") {
        onChange("qaLlmModel", "");
        onChange("qaVlmModel", "");
      }
      return;
    }

    if (field === "ocrProvider") {
      // "local" now publishes real models (PP-OCRv6 / PP-OCRv5), so it picks a first valid model
      // like any other provider instead of blanking the field.
      const first = getFirstValidModel(value, "ocr", settings?.ocrVlmModelList);
      onChange("ocrModel", first || "");
    } else if (field === "tlProvider") {
      const first = getFirstValidModel(value, "tl", settings?.tlLlmModelList);
      onChange("tlModel", first || "");
    } else if (field === "qaProvider") {
      const firstLlm = getFirstValidModel(
        value,
        "qaLLM",
        settings?.qaLlmModelList,
      );
      onChange("qaLlmModel", firstLlm || "");
      const firstVlm = getFirstValidModel(
        value,
        "qaVLM",
        settings?.qaVlmModelList,
      );
      onChange("qaVlmModel", firstVlm || "");
    }
  };

  const {
    ocrProvider,
    ocrModel,
    tlProvider,
    tlModel,
    qaProvider,
    qaLlmModel,
    qaVlmModel,
    qaMode,
    routingStrategy,
    useFallbackModels,
    cleanupMode,
    ocrMergeThreshold,
    ocrTextAngle,
    cleanupHaloGrow,
    tlRefusalFallbackModels,
    fallbackModels,
  } = value;
  // Badges for models a provider no longer lists; fetched once the accordion is opened.
  const { status: syncStatus } = useModelSyncStatus(
    token,
    expanded && showFallbackLists,
  );

  const providers = settings?.activeProviders || [];
  const ocrProviders = settings?.activeOcrProviders || [];

  const inheritedRoutingStrategy = inherited.routingStrategy || "lowest-cost";

  const overrideFields = [
    ocrProvider,
    ocrModel,
    tlProvider,
    tlModel,
    qaProvider,
    qaMode,
    qaLlmModel,
    qaVlmModel,
    routingStrategy,
    cleanupMode,
  ];
  const overriddenCount =
    overrideFields.filter((v) => v !== "").length +
    (useFallbackModels !== null ? 1 : 0) +
    (ocrMergeThreshold !== null ? 1 : 0) +
    (ocrTextAngle !== null ? 1 : 0) +
    (cleanupHaloGrow !== null ? 1 : 0) +
    (tlRefusalFallbackModels !== null ? 1 : 0) +
    FALLBACK_STAGE_ORDER.filter((stage) => fallbackModels[stage] !== undefined)
      .length;
  const inheritedCount =
    overrideFields.length + 5 + FALLBACK_STAGE_ORDER.length - overriddenCount;
  const effectiveMergeThreshold =
    ocrMergeThreshold ??
    inherited.ocrMergeThreshold ??
    settings?.ocrMergeThreshold ??
    0.35;

  const effOcrProv =
    ocrProvider ||
    inherited.ocrProvider ||
    settings?.ocrProvider ||
    "openrouter";
  // Local OCR is only locked to a single fixed value when the worker has not published its
  // det+rec catalog; once it has, PP-OCRv6 / PP-OCRv5 are selectable like any other model.
  const ocrDisabled =
    effOcrProv === "local" &&
    (settings?.providerModelsMap?.["local"]?.ocr || []).length === 0;
  // Local OCR models are PaddleOCR det+rec pairs, not vision-language models, so the default
  // "OCR VLM Model" label would be wrong for them.
  const effectiveOcrModelLabel =
    effOcrProv === "local" ? localOcrModelLabel : ocrModelLabel;
  const ocrCapabilityMissing =
    effOcrProv !== "local" &&
    isCapabilityMissing(
      settings?.providerModelsMap,
      effOcrProv,
      "ocr",
      settings?.ocrVlmModelList,
    );
  const disableQaMode = useResolvedQaModeForDisable
    ? qaMode || inherited.qaMode || ""
    : qaMode;
  const effTlProv =
    tlProvider || inherited.tlProvider || settings?.tlProvider || "openrouter";
  const tlCapabilityMissing = isCapabilityMissing(
    settings?.providerModelsMap,
    effTlProv,
    "tl",
    settings?.tlLlmModelList,
  );
  const qaLlmDisabled = disableQaMode === "vlm" || disableQaMode === "none";
  const qaVlmDisabled = disableQaMode === "llm" || disableQaMode === "none";
  const effQaProv =
    qaProvider || inherited.qaProvider || settings?.qaProvider || "openrouter";
  const qaLlmCapabilityMissing = isCapabilityMissing(
    settings?.providerModelsMap,
    effQaProv,
    "qaLLM",
    settings?.qaLlmModelList,
  );
  const qaVlmCapabilityMissing = isCapabilityMissing(
    settings?.providerModelsMap,
    effQaProv,
    "qaVLM",
    settings?.qaVlmModelList,
  );

  // When inheriting, display the inherited value so the select is never blank.
  // Picking an option sets an explicit override; the X button reverts to inherit.
  const effectiveUseFallback =
    useFallbackModels ?? inherited.useFallbackModels !== false;
  const effectiveTextAngle =
    ocrTextAngle ?? inherited.ocrTextAngle ?? settings?.ocrTextAngle ?? true;
  const effectiveHaloGrow =
    cleanupHaloGrow ??
    inherited.cleanupHaloGrow ??
    settings?.cleanupHaloGrow ??
    true;
  // System Settings' list belongs to its translation provider; under another provider the
  // backend uses that provider's saved list, which this dialog does not have. A series' own list
  // applies whatever the provider (`resolve_tl_refusal_list`: chapter, then series, first).
  const inheritedTlProv =
    inherited.tlProvider || settings?.tlProvider || "openrouter";
  const inheritedRefusalList =
    inherited.tlRefusalFallbackModelsFromSeries || effTlProv === inheritedTlProv
      ? inherited.tlRefusalFallbackModels
      : undefined;
  const inheritedRefusalText =
    inheritedRefusalList === undefined
      ? `Inherited: the list saved for ${effTlProv} in System Settings.`
      : inheritedRefusalList.length === 0
        ? "Inherited: none. A declined line is retried once on the same model without context."
        : `Inherited: ${inheritedRefusalList.join(", ")}`;
  const effectiveCleanupMode =
    cleanupMode || inherited.cleanupMode || settings?.cleanupMode || "auto";

  const inheritedQaProv =
    inherited.qaProvider || settings?.qaProvider || "openrouter";
  const stageProvider: Record<FallbackStage, string> = {
    ocr: effOcrProv,
    tl: effTlProv,
    qaLlm: effQaProv,
    qaVlm: effQaProv,
  };
  const inheritedStageProvider: Record<FallbackStage, string> = {
    ocr: inherited.ocrProvider || settings?.ocrProvider || "openrouter",
    tl: inheritedTlProv,
    qaLlm: inheritedQaProv,
    qaVlm: inheritedQaProv,
  };
  const stagePrimary: Record<FallbackStage, string | undefined> = {
    ocr: ocrModel || inherited.ocrModel || settings?.ocrModel,
    tl: tlModel || inherited.tlModel || settings?.tlModel,
    qaLlm: qaLlmModel || inherited.qaLlmModel || settings?.qaLlmModel,
    qaVlm: qaVlmModel || inherited.qaVlmModel || settings?.qaVlmModel,
  };

  /** A stage's "models to try next" row (#441): inherited text, or the scope's own list. */
  const fallbackRow = (stage: FallbackStage) => {
    const info = FALLBACK_STAGES[stage];
    const own = fallbackModels[stage];
    const provider = stageProvider[stage];
    // System Settings' list belongs to one provider; a series' own list applies to any.
    const inheritedList =
      inherited.fallbackModelsFromSeries?.[stage] ||
      provider === inheritedStageProvider[stage]
        ? inherited.fallbackModels?.[stage]
        : undefined;
    const inheritedText =
      inheritedList === undefined
        ? `Inherited: the list saved for ${provider} in System Settings.`
        : inheritedList.length === 0
          ? "Inherited: none."
          : `Inherited: ${inheritedList.join(", ")}`;
    const setStage = (next: string[] | null) => {
      const copy: FallbackOverrides = { ...fallbackModels };
      if (next === null) delete copy[stage];
      else copy[stage] = next;
      onChange("fallbackModels", copy);
    };
    return (
      <Box
        key={stage}
        sx={{ ...fieldBoxSx, gridColumn: "1 / -1" }}
      >
        {own === undefined ? (
          <Box sx={{ flex: 1, minWidth: 0 }}>
            <Typography
              component="p"
              sx={{ fontSize: "13px", fontWeight: 600, mb: 0.5 }}
            >
              {info.label}
            </Typography>
            <Typography
              component="p"
              sx={{ fontSize: "12px", color: "text.secondary", mb: 0.5 }}
            >
              {inheritedText}
            </Typography>
            <Button
              size="small"
              aria-label={`Set ${info.label} here`}
              onClick={() => setStage(inheritedList ? [...inheritedList] : [])}
            >
              Set a list here
            </Button>
          </Box>
        ) : (
          <>
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <OrderedModelList
                id={`override-${stage}-fallback-models`}
                label={info.label}
                helperText={`Overrides the inherited list. ${FALLBACK_HELP}`}
                emptyText="None at this level."
                value={own}
                options={withRegistered(
                  provider,
                  info.task,
                  settings?.providerModelsMap?.[provider]?.[info.task] ?? [],
                )}
                primary={stagePrimary[stage]}
                onAddCustom={
                  provider && provider !== "local"
                    ? (add) =>
                        setCustomRequest({
                          provider,
                          task: info.task,
                          apply: add,
                        })
                    : undefined
                }
                noteFor={(id) => modelNote(syncStatus, provider, id)}
                onChange={(next) => setStage(next)}
              />
            </Box>
            <IconButton
              aria-label={`Clear ${info.label} override`}
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => setStage(null)}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          </>
        )}
      </Box>
    );
  };

  return (
    <Accordion
      expanded={expanded}
      onChange={onToggle}
      sx={{ mt: 2 }}
    >
      <AccordionSummary expandIcon={<ExpandMoreIcon />}>
        <Typography
          variant="body2"
          sx={{
            color: "text.secondary",
          }}
        >
          Model Overrides (Optional)
        </Typography>
        <Chip
          size="small"
          label={`${overriddenCount} overridden, ${inheritedCount} inherited`}
          variant="outlined"
          sx={{ ml: 1 }}
        />
      </AccordionSummary>
      {/* Two groups of whole rows: what OCR and cleanup do to the page, then which models
          translate and check it. Each group has an even number of fields, so neither leaves a
          hole in the two-column grid; a new field needs a partner in its group. */}
      <AccordionDetails
        sx={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 1.5 }}
      >
        <Typography
          variant="overline"
          sx={groupHeadingSx}
        >
          OCR &amp; Cleanup
        </Typography>
        <Box sx={fieldBoxSx}>
          <FormControl fullWidth>
            <InputLabel>OCR Provider</InputLabel>
            <Select
              size="small"
              value={ocrProvider || inherited.ocrProvider || ""}
              label="OCR Provider"
              onChange={(e) =>
                handleProviderChange("ocrProvider", e.target.value)
              }
            >
              {ocrProviders.map((p) => (
                <MenuItem
                  key={p}
                  value={p}
                >
                  {p}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          {ocrProvider !== "" && (
            <IconButton
              aria-label="Clear OCR Provider override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => handleProviderChange("ocrProvider", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            disabled={ocrDisabled || ocrCapabilityMissing}
          >
            <InputLabel>{effectiveOcrModelLabel}</InputLabel>
            <Select
              size="small"
              value={
                ocrDisabled
                  ? settings?.localOcrModel || "local"
                  : ocrCapabilityMissing
                    ? "N/A"
                    : ocrModel || inherited.ocrModel || ""
              }
              label={effectiveOcrModelLabel}
              onChange={(e) =>
                pickModel("ocrModel", effOcrProv, "ocr", e.target.value)
              }
            >
              {ocrDisabled ? (
                <MenuItem value={settings?.localOcrModel || "local"}>
                  {settings?.localOcrModel || localOcrModelLabel}
                </MenuItem>
              ) : (
                renderModelOptions(
                  settings?.providerModelsMap,
                  effOcrProv,
                  "ocr",
                  settings?.ocrVlmModelList,
                  ocrModel || inherited.ocrModel,
                )
              )}
            </Select>
          </FormControl>
          {ocrModel !== "" && (
            <IconButton
              aria-label="Clear OCR Model override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("ocrModel", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        {/* Third, beside the OCR fields it tunes: how far apart two OCR fragments may be and
            still become one text region. */}
        <Box sx={fieldBoxSx}>
          <TextField
            fullWidth
            size="small"
            type="number"
            label="OCR Grouping Threshold"
            value={effectiveMergeThreshold}
            // The ceiling while typing, the floor on blur: a floor per keystroke turns the "0" of
            // "0.3" into 0.05 and the user can never type it.
            onChange={(e) => {
              const parsed = parseFloat(e.target.value);
              if (Number.isFinite(parsed))
                onChange("ocrMergeThreshold", Math.min(3, parsed));
            }}
            onBlur={() => {
              if (ocrMergeThreshold !== null && ocrMergeThreshold < 0.05)
                onChange("ocrMergeThreshold", 0.05);
            }}
            slotProps={{ htmlInput: { min: 0.05, max: 3, step: 0.05 } }}
          />
          {ocrMergeThreshold !== null && (
            <IconButton
              aria-label="Clear OCR Grouping Threshold override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("ocrMergeThreshold", null)}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        {/* Also an OCR-time choice: whether tilted text comes out tilted (E2). */}
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            size="small"
          >
            <InputLabel>Angle Tilted Text</InputLabel>
            <Select
              size="small"
              value={effectiveTextAngle ? "true" : "false"}
              label="Angle Tilted Text"
              onChange={(e) =>
                onChange("ocrTextAngle", e.target.value === "true")
              }
            >
              <MenuItem value="true">Enabled</MenuItem>
              <MenuItem value="false">Disabled</MenuItem>
            </Select>
          </FormControl>
          {ocrTextAngle !== null && (
            <IconButton
              aria-label="Clear Angle Tilted Text override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("ocrTextAngle", null)}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            size="small"
          >
            <InputLabel>Cleanup Mode</InputLabel>
            <Select
              size="small"
              value={effectiveCleanupMode}
              label="Cleanup Mode"
              onChange={(e) => onChange("cleanupMode", e.target.value)}
            >
              {CLEANUP_MODE_OPTIONS.map((option) => (
                <MenuItem
                  key={option.value}
                  value={option.value}
                >
                  {option.label}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          {cleanupMode !== "" && (
            <IconButton
              aria-label="Clear Cleanup Mode override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("cleanupMode", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        {/* Cleanup's partner: whether the erase mask also takes the outline or glow drawn round
            lettering on art. Moot when cleanup is off, so it is disabled then. */}
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            size="small"
            disabled={effectiveCleanupMode === "off"}
          >
            <InputLabel>Erase Text Outlines</InputLabel>
            <Select
              size="small"
              value={effectiveHaloGrow ? "true" : "false"}
              label="Erase Text Outlines"
              onChange={(e) =>
                onChange("cleanupHaloGrow", e.target.value === "true")
              }
            >
              <MenuItem value="true">Enabled</MenuItem>
              <MenuItem value="false">Disabled</MenuItem>
            </Select>
          </FormControl>
          {cleanupHaloGrow !== null && (
            <IconButton
              aria-label="Clear Erase Text Outlines override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("cleanupHaloGrow", null)}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        {showFallbackLists && fallbackRow("ocr")}
        <Typography
          variant="overline"
          sx={{
            ...groupHeadingSx,
            borderTop: 1,
            borderColor: "divider",
            pt: 1,
          }}
        >
          Translation &amp; QA
        </Typography>
        <Box sx={fieldBoxSx}>
          <FormControl fullWidth>
            <InputLabel>TL Provider</InputLabel>
            <Select
              size="small"
              value={tlProvider || inherited.tlProvider || ""}
              label="TL Provider"
              onChange={(e) =>
                handleProviderChange("tlProvider", e.target.value)
              }
            >
              {providers.map((p) => (
                <MenuItem
                  key={p}
                  value={p}
                >
                  {p}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          {tlProvider !== "" && (
            <IconButton
              aria-label="Clear TL Provider override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => handleProviderChange("tlProvider", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            disabled={tlCapabilityMissing}
          >
            <InputLabel>{tlModelLabel}</InputLabel>
            <Select
              size="small"
              value={
                tlCapabilityMissing ? "N/A" : tlModel || inherited.tlModel || ""
              }
              label={tlModelLabel}
              onChange={(e) =>
                pickModel("tlModel", effTlProv, "tl", e.target.value)
              }
            >
              {renderModelOptions(
                settings?.providerModelsMap,
                effTlProv,
                "tl",
                settings?.tlLlmModelList,
                tlModel || inherited.tlModel,
              )}
            </Select>
          </FormControl>
          {tlModel !== "" && (
            <IconButton
              aria-label="Clear TL Model override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("tlModel", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl fullWidth>
            <InputLabel>QA Provider</InputLabel>
            <Select
              size="small"
              value={qaProvider || inherited.qaProvider || ""}
              label="QA Provider"
              onChange={(e) =>
                handleProviderChange("qaProvider", e.target.value)
              }
            >
              {providers.map((p) => (
                <MenuItem
                  key={p}
                  value={p}
                >
                  {p}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          {qaProvider !== "" && (
            <IconButton
              aria-label="Clear QA Provider override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => handleProviderChange("qaProvider", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl fullWidth>
            <InputLabel>QA Mode</InputLabel>
            <Select
              size="small"
              value={qaMode || inherited.qaMode || ""}
              label="QA Mode"
              onChange={(e) => onChange("qaMode", e.target.value)}
            >
              {QA_MODES.map((m) => (
                <MenuItem
                  key={m}
                  value={m}
                >
                  {m}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          {qaMode !== "" && (
            <IconButton
              aria-label="Clear QA Mode override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("qaMode", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            disabled={qaLlmDisabled || qaLlmCapabilityMissing}
          >
            <InputLabel>QA LLM Model</InputLabel>
            <Select
              size="small"
              value={
                qaLlmCapabilityMissing
                  ? "N/A"
                  : qaLlmModel || inherited.qaLlmModel || ""
              }
              label="QA LLM Model"
              onChange={(e) =>
                pickModel("qaLlmModel", effQaProv, "qaLLM", e.target.value)
              }
            >
              {renderModelOptions(
                settings?.providerModelsMap,
                effQaProv,
                "qaLLM",
                settings?.qaLlmModelList,
                qaLlmModel || inherited.qaLlmModel,
              )}
            </Select>
          </FormControl>
          {qaLlmModel !== "" && (
            <IconButton
              aria-label="Clear QA LLM Model override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("qaLlmModel", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            disabled={qaVlmDisabled || qaVlmCapabilityMissing}
          >
            <InputLabel>QA VLM Model</InputLabel>
            <Select
              size="small"
              value={
                qaVlmCapabilityMissing
                  ? "N/A"
                  : qaVlmModel || inherited.qaVlmModel || ""
              }
              label="QA VLM Model"
              onChange={(e) =>
                pickModel("qaVlmModel", effQaProv, "qaVLM", e.target.value)
              }
            >
              {renderModelOptions(
                settings?.providerModelsMap,
                effQaProv,
                "qaVLM",
                settings?.qaVlmModelList,
                qaVlmModel || inherited.qaVlmModel,
              )}
            </Select>
          </FormControl>
          {qaVlmModel !== "" && (
            <IconButton
              aria-label="Clear QA VLM Model override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("qaVlmModel", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            size="small"
            disabled={
              ![
                ocrProvider || inherited.ocrProvider || settings?.ocrProvider,
                tlProvider || inherited.tlProvider || settings?.tlProvider,
                qaProvider || inherited.qaProvider || settings?.qaProvider,
              ].includes("openrouter")
            }
          >
            <InputLabel>Routing Strategy</InputLabel>
            <Select
              size="small"
              value={routingStrategy || inheritedRoutingStrategy}
              label="Routing Strategy"
              onChange={(e) => onChange("routingStrategy", e.target.value)}
            >
              <MenuItem value="lowest-cost">Lowest Cost</MenuItem>
              <MenuItem value="highest-throughput">Highest Throughput</MenuItem>
            </Select>
          </FormControl>
          {routingStrategy !== "" && (
            <IconButton
              aria-label="Clear Routing Strategy override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("routingStrategy", "")}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        <Box sx={fieldBoxSx}>
          <FormControl
            fullWidth
            size="small"
          >
            <InputLabel>Use Fallback Models</InputLabel>
            <Select
              size="small"
              value={effectiveUseFallback ? "true" : "false"}
              label="Use Fallback Models"
              onChange={(e) =>
                onChange("useFallbackModels", e.target.value === "true")
              }
            >
              <MenuItem value="true">Enabled</MenuItem>
              <MenuItem value="false">Disabled</MenuItem>
            </Select>
          </FormControl>
          {useFallbackModels !== null && (
            <IconButton
              aria-label="Clear Use Fallback Models override"
              size="small"
              sx={{ mt: 0.5 }}
              onClick={() => onChange("useFallbackModels", null)}
            >
              <CloseIcon fontSize="small" />
            </IconButton>
          )}
        </Box>
        {showFallbackLists &&
          (["tl", "qaLlm", "qaVlm"] as const).map((stage) =>
            fallbackRow(stage),
          )}
        {showRefusalList && (
          <Box sx={{ ...fieldBoxSx, gridColumn: "1 / -1" }}>
            {tlRefusalFallbackModels === null ? (
              <Box sx={{ flex: 1, minWidth: 0 }}>
                <Typography
                  component="p"
                  sx={{ fontSize: "13px", fontWeight: 600, mb: 0.5 }}
                >
                  Models to try when a model refuses
                </Typography>
                <Typography
                  component="p"
                  sx={{ fontSize: "12px", color: "text.secondary", mb: 0.5 }}
                >
                  {inheritedRefusalText}
                </Typography>
                <Button
                  size="small"
                  onClick={() =>
                    onChange(
                      "tlRefusalFallbackModels",
                      inheritedRefusalList ? [...inheritedRefusalList] : [],
                    )
                  }
                >
                  Set a list here
                </Button>
              </Box>
            ) : (
              <>
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <OrderedModelList
                    id="override-tl-refusal-fallback-models"
                    label="Models to try when a model refuses"
                    helperText="Overrides the inherited list. When a model declines a line, the first model here that differs from it is asked once with the page's context, then without."
                    emptyText="None. A declined line is retried once on the same model without context."
                    value={tlRefusalFallbackModels}
                    options={withRegistered(
                      effTlProv,
                      "tl",
                      settings?.providerModelsMap?.[effTlProv]?.tl ?? [],
                    )}
                    primary={tlModel || inherited.tlModel || settings?.tlModel}
                    onAddCustom={
                      effTlProv && effTlProv !== "local"
                        ? (add) =>
                            setCustomRequest({
                              provider: effTlProv,
                              task: "tl",
                              apply: add,
                            })
                        : undefined
                    }
                    noteFor={(id) => modelNote(syncStatus, effTlProv, id)}
                    onChange={(next) =>
                      onChange("tlRefusalFallbackModels", next)
                    }
                  />
                </Box>
                <IconButton
                  aria-label="Clear Models to try when a model refuses override"
                  size="small"
                  sx={{ mt: 0.5 }}
                  onClick={() => onChange("tlRefusalFallbackModels", null)}
                >
                  <CloseIcon fontSize="small" />
                </IconButton>
              </>
            )}
          </Box>
        )}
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
