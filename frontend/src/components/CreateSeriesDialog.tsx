import React, { useState, useEffect } from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControl from "@mui/material/FormControl";
import InputLabel from "@mui/material/InputLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import type { User, Series, SystemSettingsDto } from "../types";
import { isOneshot } from "../types";
import { safeFetch } from "../utils";
import { useToast } from "./ToastContext";
import ModelOverridesAccordion, {
  type ModelOverridesValue,
} from "./ModelOverridesAccordion";
import {
  cleanFallbackOverrides,
  settingsFallbackLists,
  type FallbackOverrides,
} from "../utils/fallbackLists";

interface CreateSeriesDialogProps {
  open: boolean;
  editingSeries: Series | null;
  user: User;
  onClose: () => void;
  onSuccess: (series: Series) => void;
  /**
   * Create a one-shot (#216): a series holding one chapter, made in one call. Its model
   * overrides go on the chapter. Editing a one-shot passes it as `editingSeries` instead.
   */
  oneshot?: boolean;
}

const LANG_OPTS = ["ja", "zh-TW", "zh-CN", "ko", "en"];
const TARGET_OPTS = ["en", "ja", "zh-TW", "zh-CN", "ko"];
const DIR_OPTS = [
  { value: "rtl", label: "Right to Left — Manga" },
  { value: "ltr", label: "Left to Right — Comics" },
  { value: "ttb", label: "Top to Bottom — Webtoons" },
];

const CreateSeriesDialog: React.FC<CreateSeriesDialogProps> = ({
  open,
  editingSeries,
  user,
  onClose,
  onSuccess,
  oneshot = false,
}) => {
  const forOneshot = editingSeries ? isOneshot(editingSeries) : oneshot;
  const noun = forOneshot ? "One-shot" : "Series";
  const [title, setTitle] = useState(
    editingSeries ? editingSeries.title || "" : "",
  );
  const [lang, setLang] = useState(editingSeries?.originalLanguage || "ja");
  const [targetLang, setTargetLang] = useState(
    editingSeries?.targetLanguage || "en",
  );
  const [direction, setDirection] = useState(
    editingSeries?.readingDirection || "rtl",
  );
  const [showOverrides, setShowOverrides] = useState(false);

  const [ocrProvider, setOcrProvider] = useState(
    editingSeries?.ocrProvider || "",
  );
  const [ocrModel, setOcrModel] = useState(editingSeries?.ocrModel || "");
  const [tlProvider, setTlProvider] = useState(editingSeries?.tlProvider || "");
  const [tlModel, setTlModel] = useState(editingSeries?.tlModel || "");
  const [qaProvider, setQaProvider] = useState(editingSeries?.qaProvider || "");
  const [qaLlmModel, setQaLlmModel] = useState(editingSeries?.qaLlmModel || "");
  const [qaVlmModel, setQaVlmModel] = useState(editingSeries?.qaVlmModel || "");
  const [qaMode, setQaMode] = useState(editingSeries?.qaMode || "");
  const [routingStrategy, setRoutingStrategy] = useState(
    editingSeries?.routingStrategy || "",
  );
  const [cleanupMode, setCleanupMode] = useState(
    editingSeries?.cleanupMode || "",
  );
  const [ocrMergeThreshold, setOcrMergeThreshold] = useState<number | null>(
    editingSeries?.ocrMergeThreshold ?? null,
  );
  const [ocrTextAngle, setOcrTextAngle] = useState<boolean | null>(
    editingSeries?.ocrTextAngle ?? null,
  );
  const [cleanupHaloGrow, setCleanupHaloGrow] = useState<boolean | null>(
    editingSeries?.cleanupHaloGrow ?? null,
  );
  const [tlRefusalFallbackModels, setTlRefusalFallbackModels] = useState<
    string[] | null
  >(editingSeries?.tlRefusalFallbackModels ?? null);
  const [useFallbackModels, setUseFallbackModels] = useState<boolean | null>(
    editingSeries?.useFallbackModels ?? null,
  );
  const [fallbackModels, setFallbackModels] = useState<FallbackOverrides>(
    cleanFallbackOverrides(editingSeries?.fallbackModels),
  );

  const [settings, setSettings] = useState<SystemSettingsDto | null>(null);
  const [saving, setSaving] = useState(false);
  const { showToast } = useToast();

  const [prevOpen, setPrevOpen] = useState(false);
  const [prevEditingSeries, setPrevEditingSeries] = useState<Series | null>(
    null,
  );

  if (open && (!prevOpen || editingSeries !== prevEditingSeries)) {
    setPrevOpen(true);
    setPrevEditingSeries(editingSeries);
    if (editingSeries) {
      setTitle(editingSeries.title || "");
      setLang(editingSeries.originalLanguage || "ja");
      setTargetLang(editingSeries.targetLanguage || "en");
      setDirection(editingSeries.readingDirection || "rtl");
      setOcrProvider(editingSeries.ocrProvider || "");
      setOcrModel(editingSeries.ocrModel || "");
      setTlProvider(editingSeries.tlProvider || "");
      setTlModel(editingSeries.tlModel || "");
      setQaProvider(editingSeries.qaProvider || "");
      setQaLlmModel(editingSeries.qaLlmModel || "");
      setQaVlmModel(editingSeries.qaVlmModel || "");
      setQaMode(editingSeries.qaMode || "");
      setRoutingStrategy(editingSeries.routingStrategy || "");
      setCleanupMode(editingSeries.cleanupMode || "");
      setOcrMergeThreshold(editingSeries.ocrMergeThreshold ?? null);
      setOcrTextAngle(editingSeries.ocrTextAngle ?? null);
      setCleanupHaloGrow(editingSeries.cleanupHaloGrow ?? null);
      setTlRefusalFallbackModels(editingSeries.tlRefusalFallbackModels ?? null);
      setUseFallbackModels(editingSeries.useFallbackModels ?? null);
      setFallbackModels(cleanFallbackOverrides(editingSeries.fallbackModels));
    } else {
      setTitle("");
      setLang("ja");
      setTargetLang("en");
      setDirection("rtl");
      setOcrProvider("");
      setOcrModel("");
      setTlProvider("");
      setTlModel("");
      setQaProvider("");
      setQaLlmModel("");
      setQaVlmModel("");
      setQaMode("");
      setRoutingStrategy("");
      setCleanupMode("");
      setOcrMergeThreshold(null);
      setOcrTextAngle(null);
      setCleanupHaloGrow(null);
      setTlRefusalFallbackModels(null);
      setUseFallbackModels(null);
      setFallbackModels({});
    }
  } else if (!open && prevOpen) {
    setPrevOpen(false);
  }

  useEffect(() => {
    if (open && !settings) {
      safeFetch("/api/settings", {
        headers: { Authorization: `Bearer ${user.token}` },
      })
        .then((res) => res.json())
        .then((d) => {
          setSettings(d);
        })
        .catch(() => {});
    }
  }, [open, settings, editingSeries, user.token]);

  const overridesValue: ModelOverridesValue = {
    ocrProvider,
    ocrModel,
    tlProvider,
    tlModel,
    qaProvider,
    qaLlmModel,
    qaVlmModel,
    qaMode,
    routingStrategy,
    cleanupMode,
    ocrMergeThreshold,
    ocrTextAngle,
    cleanupHaloGrow,
    useFallbackModels,
    tlRefusalFallbackModels,
    fallbackModels,
  };

  const overrideSetters: {
    [K in keyof ModelOverridesValue]: (v: ModelOverridesValue[K]) => void;
  } = {
    ocrProvider: setOcrProvider,
    ocrModel: setOcrModel,
    tlProvider: setTlProvider,
    tlModel: setTlModel,
    qaProvider: setQaProvider,
    qaLlmModel: setQaLlmModel,
    qaVlmModel: setQaVlmModel,
    qaMode: setQaMode,
    routingStrategy: setRoutingStrategy,
    cleanupMode: setCleanupMode,
    ocrMergeThreshold: setOcrMergeThreshold,
    ocrTextAngle: setOcrTextAngle,
    cleanupHaloGrow: setCleanupHaloGrow,
    tlRefusalFallbackModels: setTlRefusalFallbackModels,
    useFallbackModels: setUseFallbackModels,
    fallbackModels: setFallbackModels,
  };

  const handleOverrideChange = <K extends keyof ModelOverridesValue>(
    field: K,
    fieldValue: ModelOverridesValue[K],
  ) => {
    overrideSetters[field](fieldValue);
  };

  const handleSubmit = async () => {
    setSaving(true);
    try {
      const url = editingSeries
        ? `/api/series/${editingSeries.id}`
        : oneshot
          ? "/api/series/oneshots"
          : "/api/series";
      const res = await safeFetch(url, {
        method: editingSeries ? "PUT" : "POST",
        headers: {
          Authorization: `Bearer ${user.token}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          title,
          originalLanguage: lang,
          sourceLanguage: lang,
          targetLanguage: targetLang,
          readingDirection: direction,
          ocrProvider: ocrProvider || null,
          ocrModel: ocrModel || null,
          tlProvider: tlProvider || null,
          tlModel: tlModel || null,
          qaProvider: qaProvider || null,
          qaLlmModel: qaLlmModel || null,
          qaVlmModel: qaVlmModel || null,
          qaMode: qaMode || null,
          routingStrategy: routingStrategy || null,
          cleanupMode: cleanupMode || null,
          ocrMergeThreshold,
          ocrTextAngle,
          cleanupHaloGrow,
          useFallbackModels: useFallbackModels,
          tlRefusalFallbackModels,
          fallbackModels,
        }),
      });
      if (!res.ok) throw new Error();
      const data = await res.json();
      // The one-shot route answers { series, chapter }.
      onSuccess(!editingSeries && oneshot ? data.series : data);
      onClose();
    } catch {
      showToast(`Failed to save ${noun.toLowerCase()}`, "error");
      setSaving(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={onClose}
      maxWidth="md"
      fullWidth
    >
      <DialogTitle>
        {editingSeries ? `Edit ${noun}` : `Create ${noun}`}
      </DialogTitle>
      <DialogContent dividers>
        <TextField
          label={`${noun} Title`}
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          required
          fullWidth
          margin="normal"
          placeholder="e.g. My Hero Academia"
        />
        <Box
          sx={{
            display: "grid",
            gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr 2fr" },
            gap: 2,
            mt: 1,
          }}
        >
          <FormControl fullWidth>
            <InputLabel>Source Language</InputLabel>
            <Select
              value={lang}
              label="Source Language"
              onChange={(e) => setLang(e.target.value)}
            >
              {LANG_OPTS.map((l) => (
                <MenuItem
                  key={l}
                  value={l}
                >
                  {l}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          <FormControl fullWidth>
            <InputLabel>Target Language</InputLabel>
            <Select
              value={targetLang}
              label="Target Language"
              onChange={(e) => setTargetLang(e.target.value)}
            >
              {TARGET_OPTS.map((l) => (
                <MenuItem
                  key={l}
                  value={l}
                >
                  {l}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
          <FormControl fullWidth>
            <InputLabel>Reading Direction</InputLabel>
            <Select
              value={direction}
              label="Reading Direction"
              onChange={(e) => setDirection(e.target.value)}
            >
              {DIR_OPTS.map((d) => (
                <MenuItem
                  key={d.value}
                  value={d.value}
                >
                  {d.label}
                </MenuItem>
              ))}
            </Select>
          </FormControl>
        </Box>

        {editingSeries && forOneshot ? (
          // A one-shot's models live on its chapter (they move with it); editing them here
          // would set the series' values, which the chapter's own values hide.
          <Typography
            variant="body2"
            sx={{ color: "text.secondary", mt: 2 }}
          >
            A one-shot&apos;s models are set on its chapter: open it and use
            Edit.
          </Typography>
        ) : (
          <ModelOverridesAccordion
            token={user.token}
            expanded={showOverrides}
            onToggle={() => setShowOverrides(!showOverrides)}
            value={overridesValue}
            onChange={handleOverrideChange}
            settings={settings}
            inherited={{
              ocrProvider: settings?.ocrProvider,
              ocrModel: settings?.ocrModel,
              tlProvider: settings?.tlProvider,
              tlModel: settings?.tlModel,
              qaProvider: settings?.qaProvider,
              qaMode: settings?.qaMode,
              qaLlmModel: settings?.qaLlmModel,
              qaVlmModel: settings?.qaVlmModel,
              routingStrategy: settings?.routingStrategy,
              cleanupMode: settings?.cleanupMode,
              ocrMergeThreshold: settings?.ocrMergeThreshold,
              ocrTextAngle: settings?.ocrTextAngle,
              cleanupHaloGrow: settings?.cleanupHaloGrow,
              useFallbackModels: settings?.useFallbackModels,
              tlRefusalFallbackModels: settings?.tlRefusalFallbackModels,
              fallbackModels: settingsFallbackLists(settings),
            }}
          />
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <Button
          onClick={handleSubmit}
          variant="contained"
          disabled={!title.trim() || saving}
        >
          {saving
            ? "Saving..."
            : editingSeries
              ? `Update ${noun}`
              : `Create ${noun}`}
        </Button>
      </DialogActions>
    </Dialog>
  );
};

export default CreateSeriesDialog;
