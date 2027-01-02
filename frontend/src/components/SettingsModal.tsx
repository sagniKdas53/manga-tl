import React, { useEffect, useRef, useState } from "react";
import Badge from "@mui/material/Badge";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import CircularProgress from "@mui/material/CircularProgress";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import Typography from "@mui/material/Typography";
import useMediaQuery from "@mui/material/useMediaQuery";
import { useTheme } from "@mui/material/styles";
import { safeFetch } from "../utils";
import { CLEANUP_MODE_OPTIONS } from "../utils/cleanupModes";
import {
  catalogModels,
  firstModel,
  saveCustomModels,
  type ModelCapability,
} from "../utils/customModels";
import type { CustomModel, SystemSettingsDto } from "../types";
import CustomModelDialog, {
  type CustomModelRequest,
} from "./CustomModelDialog";
import ReasoningEffortSelect from "./ReasoningEffortSelect";
import {
  qaStageModels,
  translationStageModels,
} from "../utils/reasoningEfforts";
import { useToast } from "./ToastContext";
import ModelSyncPanel from "./ModelSyncPanel";
import ModelChain from "./settings/ModelChain";
import { NumberRow, SelectRow, SwitchRow } from "./settings/SettingRow";
import { FALLBACK_STAGES, type FallbackStage } from "../utils/fallbackLists";
import { modelNote, syncChanges, useModelSyncStatus } from "../utils/modelSync";
import { QA_MODE_OPTIONS, qaOffReason } from "../utils/qaModes";

export interface SettingsModalProps {
  isOpen: boolean;
  onClose: () => void;
  /** Called once a save succeeds, before the dialog closes. */
  onSaved?: () => void;
  token?: string;
}

const TABS = [
  { id: "ocr", label: "OCR" },
  { id: "tl", label: "Translation" },
  { id: "qa", label: "Quality check" },
  { id: "page", label: "Cleanup and text" },
  { id: "models", label: "Model updates" },
] as const;
type TabId = (typeof TABS)[number]["id"];

/** The tab a missing model's setting is on. */
const tabOfField = (field: string): TabId =>
  field.startsWith("ocr") ? "ocr" : field.startsWith("tl") ? "tl" : "qa";

const PROVIDER_REFETCH_DELAY_MS = 2000;
// About a minute: long enough for a worker on a cold start to publish its catalog (#192).
const MAX_PROVIDER_REFETCH_ATTEMPTS = 30;

/** A provider is unavailable when unset or not among the active providers. */
const isProviderUnavailable = (
  value: string | undefined,
  activeProviders: string[],
) => !value || (activeProviders.length > 0 && !activeProviders.includes(value));

/** True while the dialog should keep polling. An empty catalog counts: on a cold start the
 * worker has not published its providers yet, and stopping then left every picker at N/A
 * until the dialog was reopened (#192). */
const isAnyProviderUnavailable = (data: SystemSettingsDto) => {
  const activeProviders = data.activeProviders || [];
  return (
    activeProviders.length === 0 ||
    isProviderUnavailable(data.tlProvider, activeProviders) ||
    isProviderUnavailable(data.qaProvider, activeProviders)
  );
};

/**
 * The global defaults for OCR, translation, quality check and page output. Series and chapters
 * inherit them unless they set their own.
 *
 * One tab per stage. Each stage's models are one ranked list (`ModelChain`): the first is the
 * stage's model, the rest its fallbacks, though the backend stores them as two settings.
 * Explanations sit behind info icons, so a tab shows controls and little else.
 */
const SettingsModal: React.FC<SettingsModalProps> = ({
  isOpen,
  onClose,
  onSaved,
  token,
}) => {
  const [settings, setSettings] = useState<SystemSettingsDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [tab, setTab] = useState<TabId>("ocr");
  const theme = useTheme();
  const narrow = useMediaQuery(theme.breakpoints.down("sm"));
  const [saving, setSaving] = useState(false);
  const [customRequest, setCustomRequest] = useState<CustomModelRequest | null>(
    null,
  );
  const { showToast } = useToast();
  const {
    status: syncStatus,
    syncing,
    sync: runModelSync,
  } = useModelSyncStatus(token, isOpen);

  const providers = settings?.activeProviders || [];
  const ocrProviders = settings?.activeOcrProviders || [];

  // The providers the saved lists belong to. A list is per provider, and a save that switches the
  // provider ignores a list carried with it, so the list editors wait for that save.
  const [savedProviders, setSavedProviders] = useState<{
    ocr?: string;
    tl?: string;
    qa?: string;
  }>({});
  const [providerWaitExpired, setProviderWaitExpired] = useState(false);
  const refetchAttemptsRef = useRef(0);
  const refetchTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const savingRef = useRef(false);

  useEffect(() => {
    savingRef.current = saving;
  }, [saving]);

  useEffect(() => {
    if (!isOpen) return;
    refetchAttemptsRef.current = 0;

    // Silently refetch settings in the background while the backend has not
    // published usable providers yet. Merges only the provider-related fields
    // so in-progress user edits are never clobbered.
    const scheduleRefetch = () => {
      if (refetchAttemptsRef.current >= MAX_PROVIDER_REFETCH_ATTEMPTS) {
        setProviderWaitExpired(true);
        return;
      }
      refetchAttemptsRef.current += 1;
      refetchTimeoutRef.current = setTimeout(
        refetchSettings,
        PROVIDER_REFETCH_DELAY_MS,
      );
    };

    const refetchSettings = () => {
      if (savingRef.current) return;
      safeFetch("/api/settings", {
        headers: token ? { Authorization: `Bearer ${token}` } : {},
      })
        .then((res) => (res.ok ? res.json() : null))
        .then((data: SystemSettingsDto | null) => {
          if (data) {
            setSavedProviders((prev) => ({
              ocr: data.ocrProvider ?? prev.ocr,
              tl: data.tlProvider ?? prev.tl,
              qa: data.qaProvider ?? prev.qa,
            }));
            setSettings((prev) =>
              prev
                ? {
                    ...prev,
                    tlProvider: data.tlProvider ?? prev.tlProvider,
                    qaProvider: data.qaProvider ?? prev.qaProvider,
                    activeProviders:
                      data.activeProviders ?? prev.activeProviders,
                    providerModelsMap:
                      data.providerModelsMap ?? prev.providerModelsMap,
                  }
                : prev,
            );
          }
          if (!data || isAnyProviderUnavailable(data)) scheduleRefetch();
        })
        .catch(() => {
          scheduleRefetch();
        });
    };

    safeFetch("/api/settings", {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    })
      .then((res) => {
        if (!res.ok) throw new Error("Failed to fetch settings");
        return res.json();
      })
      .then((data) => {
        setSettings(data);
        setSavedProviders({
          ocr: data?.ocrProvider,
          tl: data?.tlProvider,
          qa: data?.qaProvider,
        });
        setProviderWaitExpired(false);
        setLoading(false);
        if (isAnyProviderUnavailable(data)) scheduleRefetch();
      })
      .catch((err) => {
        console.error(err);
        showToast("Failed to load settings", "error");
        setLoading(false);
      });

    return () => {
      if (refetchTimeoutRef.current) {
        clearTimeout(refetchTimeoutRef.current);
        refetchTimeoutRef.current = null;
      }
    };
  }, [isOpen, token, showToast]);

  const handleSave = async () => {
    if (!settings) return;
    setSaving(true);
    try {
      const headers: Record<string, string> = {
        "Content-Type": "application/json",
      };
      if (token) {
        headers["Authorization"] = `Bearer ${token}`;
      }
      const res = await safeFetch("/api/settings", {
        method: "PUT",
        headers,
        body: JSON.stringify(settings),
      });
      if (!res.ok) throw new Error("Failed to save settings");
      const updated = await res.json();
      setSettings(updated);
      setSavedProviders({
        ocr: updated?.ocrProvider,
        tl: updated?.tlProvider,
        qa: updated?.qaProvider,
      });
      showToast("Settings saved successfully", "success");
      onSaved?.();
      onClose();
    } catch (err) {
      console.error(err);
      showToast("Failed to save settings", "error");
    } finally {
      setSaving(false);
    }
  };

  const handleChange = (
    field: keyof SystemSettingsDto,
    value: SystemSettingsDto[keyof SystemSettingsDto],
  ) => {
    setSettings((prev) => (prev ? { ...prev, [field]: value } : prev));
  };

  /** Custom IDs are saved on their own endpoint at once; the model lists follow locally. */
  const applyCustomModels = (models: CustomModel[]) => {
    setSettings((prev) => {
      if (!prev) return prev;
      const map = { ...(prev.providerModelsMap ?? {}) };
      for (const [provider, tasks] of Object.entries(map)) {
        const next = { ...tasks };
        for (const [task, list] of Object.entries(next)) {
          next[task] = list.filter((m) => !m.custom);
        }
        map[provider] = next;
      }
      for (const m of models) {
        const tasks = map[m.provider];
        if (!tasks) continue;
        const list = tasks[m.task] ?? [];
        if (!list.some((entry) => entry.id === m.id)) {
          tasks[m.task] = [...list, { id: m.id, name: m.id, custom: true }];
        }
      }
      return { ...prev, customModels: models, providerModelsMap: map };
    });
  };

  const removeCustomModel = async (model: CustomModel) => {
    try {
      const remaining = (settings?.customModels ?? []).filter(
        (m) =>
          !(
            m.provider === model.provider &&
            m.task === model.task &&
            m.id === model.id
          ),
      );
      applyCustomModels(await saveCustomModels(remaining, token));
    } catch (err) {
      console.error(err);
      showToast("Could not remove the custom model", "error");
    }
  };

  /** The stage's models for `provider`, as the pickers list them. */
  const stageModels = (stage: FallbackStage, provider: string) => {
    const legacy = {
      ocr: settings?.ocrVlmModelList,
      tl: settings?.tlLlmModelList,
      qaLlm: settings?.qaLlmModelList,
      qaVlm: settings?.qaVlmModelList,
    }[stage];
    return catalogModels(
      settings,
      provider,
      FALLBACK_STAGES[stage].task,
      legacy,
    );
  };

  const handleProviderChange = (
    field: "ocrProvider" | "tlProvider" | "qaProvider",
    value: string,
  ) => {
    handleChange(field, value);
    for (const stage of ["ocr", "tl", "qaLlm", "qaVlm"] as const) {
      const info = FALLBACK_STAGES[stage];
      if (info.providerKey === field)
        handleChange(info.modelKey, firstModel(stageModels(stage, value)));
    }
  };

  /**
   * "Sync models now": the pickers take the new catalog, and the model fields follow when the
   * sync changed any. Other unsaved edits stay.
   */
  const handleModelSync = async () => {
    try {
      const result = await runModelSync();
      const changes = syncChanges(result.lastCheck);
      const res = await safeFetch("/api/settings", {
        headers: token ? { Authorization: `Bearer ${token}` } : {},
      });
      if (res.ok) {
        const fresh = (await res.json()) as SystemSettingsDto;
        setSettings((prev) =>
          prev
            ? {
                ...prev,
                providerModelsMap: fresh.providerModelsMap,
                activeProviders: fresh.activeProviders,
                activeOcrProviders: fresh.activeOcrProviders,
                ...(changes
                  ? {
                      ocrModel: fresh.ocrModel,
                      tlModel: fresh.tlModel,
                      qaLlmModel: fresh.qaLlmModel,
                      qaVlmModel: fresh.qaVlmModel,
                      ocrFallbackModels: fresh.ocrFallbackModels,
                      tlFallbackModels: fresh.tlFallbackModels,
                      qaLlmFallbackModels: fresh.qaLlmFallbackModels,
                      qaVlmFallbackModels: fresh.qaVlmFallbackModels,
                      tlRefusalFallbackModels: fresh.tlRefusalFallbackModels,
                    }
                  : {}),
              }
            : fresh,
        );
      }
      showToast(
        changes
          ? `Models synced: ${changes}`
          : "Models synced, nothing to change",
        "success",
      );
    } catch (err) {
      showToast(
        err instanceof Error ? err.message : "Could not sync models",
        "error",
      );
    }
  };

  const savedProvider = (stage: FallbackStage) =>
    stage === "ocr"
      ? savedProviders.ocr
      : stage === "tl"
        ? savedProviders.tl
        : savedProviders.qa;

  const addCustom = (provider: string, task: ModelCapability) =>
    provider && provider !== "local"
      ? (add: (id: string) => void, typed: string) =>
          setCustomRequest({ provider, task, apply: add, typed })
      : undefined;

  /** A stage's model and its fallbacks as one ranked list. */
  const stageChain = (
    stage: FallbackStage,
    title: string,
    help: string,
    extra: { withProvider?: boolean; offReason?: string | null } = {},
  ) => {
    if (!settings) return null;
    const info = FALLBACK_STAGES[stage];
    const provider = settings[info.providerKey];
    const options = stageModels(stage, provider);
    const primary =
      settings[info.modelKey] ||
      (stage === "ocr" ? settings.localOcrModel || "" : "");
    const fallbacks = settings[info.settingsKey] ?? [];
    // A list belongs to the provider it was saved for, so it waits for a provider change to save.
    const saved = savedProvider(stage);
    const switched = saved !== undefined && provider !== saved;
    const value = [primary, ...(switched ? [] : fallbacks)].filter(
      (id, i, all) => id && all.indexOf(id) === i,
    );
    const backupsOff = settings.useFallbackModels === false;
    return (
      <ModelChain
        title={title}
        help={help}
        value={value}
        required
        single={switched}
        options={options}
        provider={
          extra.withProvider === false
            ? undefined
            : {
                label: `${title} provider`,
                value: provider,
                options: stage === "ocr" ? ocrProviders : providers,
                onChange: (next) =>
                  handleProviderChange(info.providerKey, next),
              }
        }
        offReason={extra.offReason}
        backupsOff={backupsOff}
        footnote={
          switched
            ? `Save to choose more ${provider} models.`
            : backupsOff && value.length > 1
              ? "Only the first is used: fallbacks are off under Model updates."
              : options.length === 0 && providers.length > 0
                ? `${provider} offers no model for this.`
                : undefined
        }
        onAddCustom={addCustom(provider, info.task)}
        noteFor={(id) => modelNote(syncStatus, provider, id)}
        onChange={(next) => {
          handleChange(info.modelKey, next[0] ?? "");
          if (!switched) handleChange(info.settingsKey, next.slice(1));
        }}
      />
    );
  };

  const missingTabs = new Set(
    (syncStatus?.models ?? [])
      .flatMap((m) => m.uses)
      .filter((u) => u.scope === "settings")
      .map((u) => tabOfField(u.field)),
  );

  const renderTab = (current: SystemSettingsDto) => {
    switch (tab) {
      case "ocr":
        return (
          <>
            {stageChain(
              "ocr",
              "OCR",
              "Finds and reads the text on a page. The first model is used; the next one takes over when it fails.",
            )}
            <Box>
              <NumberRow
                label="Grouping distance"
                help="Joins pieces of text closer than this many characters into one region. Higher joins more. Applies the next time OCR runs on a page."
                value={current.ocrMergeThreshold ?? 0.35}
                min={0.05}
                max={3}
                step={0.05}
                onChange={(v) => handleChange("ocrMergeThreshold", v)}
              />
              <SwitchRow
                label="Turn text to match tilted lines"
                help="Off sets every text level. Applies the next time OCR runs on a page."
                checked={current.ocrTextAngle !== false}
                onChange={(v) => handleChange("ocrTextAngle", v)}
              />
            </Box>
          </>
        );
      case "tl":
        return (
          <>
            {stageChain(
              "tl",
              "Translation",
              "The first model translates; the next one takes over when it fails or is withdrawn.",
            )}
            <ModelChain
              title="If a model refuses"
              help="When a model declines a line, the first one here that differs from it is asked instead, with the page's context and then without."
              value={current.tlRefusalFallbackModels ?? []}
              options={stageModels("tl", current.tlProvider)}
              offReason={
                savedProviders.tl !== undefined &&
                current.tlProvider !== savedProviders.tl
                  ? `Save first to choose ${current.tlProvider} models.`
                  : null
              }
              emptyText="None. The same model is asked once more, without context."
              onAddCustom={addCustom(current.tlProvider, "tl")}
              noteFor={(id) => modelNote(syncStatus, current.tlProvider, id)}
              onChange={(next) => handleChange("tlRefusalFallbackModels", next)}
            />
            <Box>
              <ReasoningEffortSelect
                label="Translation reasoning"
                value={current.tlReasoningEffort ?? ""}
                models={translationStageModels(current)}
                onChange={(v) => handleChange("tlReasoningEffort", v)}
              />
              <SwitchRow
                label="Ask models to flag refusals"
                help="Each translated line also says whether the model declined it, and why. Refusals are still detected when this is off."
                checked={current.refusalFields === true}
                onChange={(v) => handleChange("refusalFields", v)}
              />
            </Box>
          </>
        );
      case "qa":
        return (
          <>
            <Box>
              <SelectRow
                label="Check translations with"
                help="Automatic uses vision when a vision model is set, otherwise text."
                value={current.qaMode || "auto"}
                options={QA_MODE_OPTIONS}
                onChange={(v) => handleChange("qaMode", v)}
              />
              <SelectRow
                label="Quality check provider"
                value={
                  providers.includes(current.qaProvider)
                    ? current.qaProvider
                    : ""
                }
                options={[
                  ...(providers.includes(current.qaProvider)
                    ? []
                    : [{ value: "", label: "Not available", disabled: true }]),
                  ...providers.map((p) => ({ value: p, label: p })),
                ]}
                onChange={(v) => handleProviderChange("qaProvider", v)}
              />
            </Box>
            {stageChain(
              "qaLlm",
              "Text check",
              "Reads the original and the translation. The next model takes over when the first fails.",
              {
                withProvider: false,
                offReason: qaOffReason(current.qaMode, "llm"),
              },
            )}
            {stageChain(
              "qaVlm",
              "Vision check",
              "Looks at the finished page. The next model is asked only about the regions the first one gave no answer for.",
              {
                withProvider: false,
                offReason: qaOffReason(current.qaMode, "vlm"),
              },
            )}
            <Box>
              <ReasoningEffortSelect
                label="Quality check reasoning"
                value={current.qaReasoningEffort ?? ""}
                models={qaStageModels(current)}
                onChange={(v) => handleChange("qaReasoningEffort", v)}
              />
              <SwitchRow
                label="Show regions instead of the whole page"
                help="The vision model sees a crop of each region rather than the full page."
                checked={current.qaVisionCrops === true}
                onChange={(v) => handleChange("qaVisionCrops", v)}
              />
              {current.qaVisionCrops === true && (
                <SwitchRow
                  label="Skip regions that can't be cropped"
                  help="Rare: a region with no usable box. On flags it for your review; off sends the whole page for it."
                  checked={current.qaSkipUncroppable === true}
                  onChange={(v) => handleChange("qaSkipUncroppable", v)}
                />
              )}
            </Box>
          </>
        );
      case "page":
        return (
          <>
            <Box>
              <SelectRow
                label="Cleanup"
                help="How the art under erased lettering is rebuilt. Applies to pages cleaned from now on; redo OCR to clean a page again."
                value={current.cleanupMode || "auto"}
                options={CLEANUP_MODE_OPTIONS}
                onChange={(v) => handleChange("cleanupMode", v)}
              />
              <SwitchRow
                label="Erase text outlines"
                help="Also erases the outline or glow around lettering on art. Off erases the letters only."
                disabled={current.cleanupMode === "off"}
                checked={current.cleanupHaloGrow !== false}
                onChange={(v) => handleChange("cleanupHaloGrow", v)}
              />
            </Box>
            <Box>
              <Typography
                component="h3"
                variant="subtitle2"
                sx={{ fontWeight: 700 }}
              >
                Space around text
              </Typography>
              <Typography
                variant="caption"
                component="p"
                sx={{ color: "text.secondary" }}
              >
                Applies to pages rendered from now on.
              </Typography>
              <NumberRow
                label="Padding"
                help="A share of each box's shorter side, kept between the smallest and largest padding below."
                unit="%"
                value={current.textBoxPaddingPercent ?? 4}
                min={0}
                max={50}
                onChange={(v) => handleChange("textBoxPaddingPercent", v)}
              />
              <NumberRow
                label="Smallest padding"
                unit="px"
                value={current.textBoxPaddingMinPx ?? 0}
                min={0}
                max={64}
                onChange={(v) => handleChange("textBoxPaddingMinPx", v)}
              />
              <NumberRow
                label="Largest padding"
                help="0 turns padding off."
                unit="px"
                value={current.textBoxPaddingMaxPx ?? 4}
                min={0}
                max={64}
                onChange={(v) => handleChange("textBoxPaddingMaxPx", v)}
              />
              <NumberRow
                label="Box area text may fill"
                help="Of what is left after the padding. 100 uses all of it."
                unit="%"
                value={current.textBoxSafetyPercent ?? 100}
                min={1}
                max={100}
                onChange={(v) => handleChange("textBoxSafetyPercent", v)}
              />
            </Box>
          </>
        );
      case "models":
        return (
          <>
            <ModelSyncPanel
              status={syncStatus}
              syncing={syncing}
              onSync={() => void handleModelSync()}
            />
            <Box>
              <SwitchRow
                label="Keep models current"
                help={`Fills empty fallback lists with free models. A withdrawn model is replaced after ${syncStatus?.retireAfterHours ?? 48} hours, or at once with Sync models now. Paid models are never added for you, and custom IDs are never changed.`}
                checked={current.autoModels !== false}
                onChange={(v) => handleChange("autoModels", v)}
              />
              <SwitchRow
                label="Use fallback models"
                help="Off: only the first model of each list is used, and a job fails when it does."
                checked={current.useFallbackModels !== false}
                onChange={(v) => handleChange("useFallbackModels", v)}
              />
              <SelectRow
                label="OpenRouter prefers"
                help="Which host OpenRouter sends a request to when several offer the same model."
                disabled={
                  ![
                    current.ocrProvider,
                    current.tlProvider,
                    current.qaProvider,
                  ].includes("openrouter")
                }
                value={current.routingStrategy || "lowest-cost"}
                options={[
                  { value: "lowest-cost", label: "Lowest cost" },
                  { value: "highest-throughput", label: "Highest speed" },
                ]}
                onChange={(v) => handleChange("routingStrategy", v)}
              />
            </Box>
            {(current.customModels ?? []).length > 0 && (
              <Box>
                <Typography
                  component="h3"
                  variant="subtitle2"
                  sx={{ fontWeight: 700, mb: 1 }}
                >
                  Custom model IDs
                </Typography>
                {(current.customModels ?? []).map((m) => (
                  <Chip
                    key={`${m.provider}/${m.task}/${m.id}`}
                    size="small"
                    label={`${m.id} · ${m.provider} ${m.task}`}
                    onDelete={() => void removeCustomModel(m)}
                    sx={{ mr: 0.5, mb: 0.5 }}
                  />
                ))}
              </Box>
            )}
          </>
        );
    }
  };

  return (
    <Dialog
      open={isOpen}
      onClose={onClose}
      fullWidth
      fullScreen={narrow}
      maxWidth="md"
      aria-labelledby="settings-dialog-title"
      // A fixed height, so the dialog does not jump when the tab changes.
      slotProps={{
        paper: { sx: narrow ? {} : { height: "min(760px, 90vh)" } },
      }}
    >
      <DialogTitle id="settings-dialog-title">System Settings</DialogTitle>
      <DialogContent
        dividers
        sx={{
          p: 0,
          display: "flex",
          flexDirection: narrow ? "column" : "row",
          overflow: "hidden",
        }}
      >
        {loading || !settings ? (
          <Box
            sx={{
              flex: 1,
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              justifyContent: "center",
              gap: 1,
            }}
          >
            {loading ? (
              <>
                <CircularProgress size={28} />
                <Typography>Loading settings...</Typography>
              </>
            ) : (
              <Typography color="error">Failed to load settings.</Typography>
            )}
          </Box>
        ) : (
          <>
            <Tabs
              value={tab}
              onChange={(_, next: TabId) => setTab(next)}
              orientation={narrow ? "horizontal" : "vertical"}
              variant="scrollable"
              allowScrollButtonsMobile
              aria-label="Settings sections"
              sx={{
                flexShrink: 0,
                ...(narrow
                  ? { borderBottom: 1 }
                  : { borderRight: 1, width: 184, pt: 1 }),
                // After the border shorthands, which would reset it.
                borderColor: "divider",
              }}
            >
              {TABS.map((t) => (
                <Tab
                  key={t.id}
                  value={t.id}
                  id={`settings-tab-${t.id}`}
                  aria-controls={`settings-panel-${t.id}`}
                  label={
                    <Badge
                      color="warning"
                      variant="dot"
                      invisible={!missingTabs.has(t.id)}
                      sx={{ "& .MuiBadge-badge": { right: -8, top: 8 } }}
                    >
                      {t.label}
                    </Badge>
                  }
                  sx={{
                    textTransform: "none",
                    minHeight: 44,
                    ...(narrow ? {} : { alignItems: "flex-start" }),
                  }}
                />
              ))}
            </Tabs>
            <Box
              role="tabpanel"
              id={`settings-panel-${tab}`}
              aria-labelledby={`settings-tab-${tab}`}
              sx={{
                flex: 1,
                minWidth: 0,
                overflowY: "auto",
                p: { xs: 2, sm: 3 },
                display: "flex",
                flexDirection: "column",
                gap: 2.5,
                "& > *": { flexShrink: 0 },
              }}
            >
              {providers.length === 0 && (
                <Typography
                  role="status"
                  variant="body2"
                  color={
                    providerWaitExpired ? "warning.main" : "text.secondary"
                  }
                  sx={{ display: "flex", alignItems: "center", gap: 1 }}
                >
                  {!providerWaitExpired && <CircularProgress size={14} />}
                  {providerWaitExpired
                    ? "The worker has not published any providers yet. Reopen Settings once it is running."
                    : "Waiting for the worker to publish providers. The model lists fill in when it does."}
                </Typography>
              )}
              {renderTab(settings)}
            </Box>
          </>
        )}
      </DialogContent>
      <CustomModelDialog
        request={customRequest}
        onClose={() => setCustomRequest(null)}
        token={token}
        onRegistered={applyCustomModels}
      />
      <DialogActions>
        <Button
          onClick={onClose}
          disabled={saving}
        >
          Cancel
        </Button>
        <Button
          onClick={handleSave}
          variant="contained"
          disabled={saving || loading}
        >
          {saving ? "Saving..." : "Save Settings"}
        </Button>
      </DialogActions>
    </Dialog>
  );
};

export default SettingsModal;
