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
import type { User, Series, SystemSettingsDto } from "../types";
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

interface EditSeriesDialogProps {
  open: boolean;
  series: Series;
  user: User;
  onClose: () => void;
  onSuccess: (data: Series) => void;
}

const LANG_OPTS = ["ja", "zh-TW", "zh-CN", "ko", "en"];
const TARGET_OPTS = ["en", "ja", "zh-TW", "zh-CN", "ko"];
const DIR_OPTS = [
  { value: "rtl", label: "Right to Left (Manga)" },
  { value: "ltr", label: "Left to Right (Comics)" },
  { value: "ttb", label: "Top to Bottom (Webtoons)" },
];

export const EditSeriesDialog: React.FC<EditSeriesDialogProps> = ({
  open,
  series,
  user,
  onClose,
  onSuccess,
}) => {
  const { showToast } = useToast();
  const [settings, setSettings] = useState<SystemSettingsDto | null>(null);
  const [title, setTitle] = useState(series.title);
  const [lang, setLang] = useState(
    series.sourceLanguage || series.originalLanguage || "ja",
  );
  const [targetLang, setTargetLang] = useState(series.targetLanguage || "en");
  const [direction, setDirection] = useState(series.readingDirection);
  const [saving, setSaving] = useState(false);

  const [ocrProvider, setOcrProvider] = useState(series.ocrProvider || "");
  const [ocrModel, setOcrModel] = useState(series.ocrModel || "");
  const [tlProvider, setTlProvider] = useState(series.tlProvider || "");
  const [tlModel, setTlModel] = useState(series.tlModel || "");
  const [qaProvider, setQaProvider] = useState(series.qaProvider || "");
  const [qaLlmModel, setQaLlmModel] = useState(series.qaLlmModel || "");
  const [qaVlmModel, setQaVlmModel] = useState(series.qaVlmModel || "");
  const [qaMode, setQaMode] = useState(series.qaMode || "");
  const [routingStrategy, setRoutingStrategy] = useState(
    series.routingStrategy || "",
  );
  const [cleanupMode, setCleanupMode] = useState(series.cleanupMode || "");
  const [ocrMergeThreshold, setOcrMergeThreshold] = useState<number | null>(
    series.ocrMergeThreshold ?? null,
  );
  const [ocrTextAngle, setOcrTextAngle] = useState<boolean | null>(
    series.ocrTextAngle ?? null,
  );
  const [cleanupHaloGrow, setCleanupHaloGrow] = useState<boolean | null>(
    series.cleanupHaloGrow ?? null,
  );
  const [tlRefusalFallbackModels, setTlRefusalFallbackModels] = useState<
    string[] | null
  >(series.tlRefusalFallbackModels ?? null);
  const [useFallbackModels, setUseFallbackModels] = useState<boolean | null>(
    series.useFallbackModels ?? null,
  );
  const [fallbackModels, setFallbackModels] = useState<FallbackOverrides>(
    cleanFallbackOverrides(series.fallbackModels),
  );
  const [overridesOpen, setOverridesOpen] = useState(false);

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

  useEffect(() => {
    if (open) {
      safeFetch("/api/settings", {
        headers: { Authorization: `Bearer ${user.token}` },
      })
        .then((r) => (r.ok ? r.json() : null))
        .then((d) => d && setSettings(d))
        .catch(console.error);
    }
  }, [open, user.token]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    try {
      const res = await safeFetch(`/api/series/${series.id}`, {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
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
      if (res.ok) {
        const data: Series = await res.json();
        onSuccess(data);
        onClose();
      } else {
        showToast("Failed to update series", "error");
      }
    } catch {
      showToast("Error updating series", "error");
    } finally {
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
      <DialogTitle>Edit Series</DialogTitle>
      <form onSubmit={handleSubmit}>
        <DialogContent dividers>
          <TextField
            label="Series Title"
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

          <ModelOverridesAccordion
            token={user.token}
            expanded={overridesOpen}
            onToggle={() => setOverridesOpen(!overridesOpen)}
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
            useResolvedQaModeForDisable={false}
          />
        </DialogContent>
        <DialogActions>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            type="submit"
            variant="contained"
            disabled={saving}
          >
            {saving ? "Saving..." : "Save"}
          </Button>
        </DialogActions>
      </form>
    </Dialog>
  );
};

export default EditSeriesDialog;
