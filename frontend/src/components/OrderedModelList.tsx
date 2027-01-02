import React from "react";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import FormControl from "@mui/material/FormControl";
import FormHelperText from "@mui/material/FormHelperText";
import IconButton from "@mui/material/IconButton";
import InputLabel from "@mui/material/InputLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Typography from "@mui/material/Typography";
import ArrowDownwardIcon from "@mui/icons-material/ArrowDownward";
import ArrowUpwardIcon from "@mui/icons-material/ArrowUpward";
import CloseIcon from "@mui/icons-material/Close";
import { modelOptionLabel } from "../modelPricing";
import type { ModelEntry } from "../types";
import { CUSTOM_MODEL_VALUE } from "../utils/customModels";
import type { ModelNote } from "../utils/modelSync";

/**
 * An ordered list of exact catalog model IDs (refusal plan §4): the refusal alternates beside the
 * translation model, the vision alternates beside the vision QA model.
 *
 * Only catalog entries (custom IDs included) can be added, each shown with its price or tier
 * before it is picked. With `onAddCustom`, "Custom model ID…" registers a model the catalog does
 * not list and adds it, as in every other model list. A saved ID the catalog no longer lists is
 * kept and marked, not dropped: during a catalog outage the saved choice survives, and the backend
 * refuses new unvalidated IDs (custom ones too, so "Custom model ID…" waits for the catalog).
 * The order is the preference: the worker uses the first eligible entry only.
 *
 * Model sync (#440): `noteFor` badges an entry its provider no longer lists ("Not listed", then
 * "Retired" once its two days are up and the clean-up has run).
 */
const OrderedModelList: React.FC<{
  id: string;
  label: string;
  helperText: string;
  /** What an empty list means, in words. */
  emptyText: string;
  value: string[];
  /** The catalog for this provider and task. */
  options: ModelEntry[];
  /** The model this list backs up; listing it does nothing, so it is marked. */
  primary?: string;
  /** Why the list cannot be edited right now, shown in place of the add control. */
  disabledReason?: string | null;
  /**
   * Offer "Custom model ID…": called with the step that adds the ID once it is registered
   * (`CustomModelDialog`). Absent where custom IDs make no sense (the local provider).
   */
  onAddCustom?: (add: (id: string) => void) => void;
  /** A badge for an entry the provider no longer lists. */
  noteFor?: (modelId: string) => ModelNote | null;
  onChange: (next: string[]) => void;
}> = ({
  id,
  label,
  helperText,
  emptyText,
  value,
  options,
  primary,
  disabledReason = null,
  onAddCustom,
  noteFor,
  onChange,
}) => {
  const byId = new Map(options.map((m) => [m.id, m]));
  const canAddCustom = Boolean(onAddCustom) && options.length > 0;
  const addable = options.filter((m) => !value.includes(m.id));
  const locked = disabledReason !== null;
  const move = (from: number, to: number) => {
    const next = [...value];
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item);
    onChange(next);
  };

  return (
    <Box
      role="group"
      aria-labelledby={`${id}-label`}
    >
      <Typography
        id={`${id}-label`}
        component="p"
        sx={{ fontSize: "13px", fontWeight: 600, mb: 0.5 }}
      >
        {label}
      </Typography>
      {value.length === 0 ? (
        <Typography
          component="p"
          sx={{ fontSize: "12px", color: "text.secondary", mb: 0.5 }}
        >
          {emptyText}
        </Typography>
      ) : (
        <Box
          component="ol"
          aria-label={label}
          sx={{ m: 0, mb: 0.5, pl: 3 }}
        >
          {value.map((modelId, index) => {
            const entry = byId.get(modelId);
            const name = entry ? modelOptionLabel(entry) : modelId;
            return (
              <Box
                component="li"
                key={modelId}
                sx={{ fontSize: "12px" }}
              >
                <Box sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
                  <Box
                    component="span"
                    sx={{ flex: 1, wordBreak: "break-all" }}
                  >
                    {name}
                    {!entry &&
                      options.length > 0 &&
                      " (not in the catalog now)"}
                    {!entry &&
                      options.length === 0 &&
                      " (availability unknown)"}
                    {modelId === primary && " (the primary itself, skipped)"}
                  </Box>
                  {(() => {
                    const note = noteFor?.(modelId);
                    return note ? (
                      <Chip
                        size="small"
                        label={note.label}
                        color={note.color}
                        title={note.title}
                        variant="outlined"
                      />
                    ) : null;
                  })()}
                  <IconButton
                    size="small"
                    aria-label={`Move ${modelId} up`}
                    disabled={locked || index === 0}
                    onClick={() => move(index, index - 1)}
                  >
                    <ArrowUpwardIcon fontSize="inherit" />
                  </IconButton>
                  <IconButton
                    size="small"
                    aria-label={`Move ${modelId} down`}
                    disabled={locked || index === value.length - 1}
                    onClick={() => move(index, index + 1)}
                  >
                    <ArrowDownwardIcon fontSize="inherit" />
                  </IconButton>
                  <IconButton
                    size="small"
                    aria-label={`Remove ${modelId}`}
                    disabled={locked}
                    onClick={() => onChange(value.filter((m) => m !== modelId))}
                  >
                    <CloseIcon fontSize="inherit" />
                  </IconButton>
                </Box>
              </Box>
            );
          })}
        </Box>
      )}
      {locked ? (
        <FormHelperText>{disabledReason}</FormHelperText>
      ) : (
        <FormControl
          fullWidth
          size="small"
        >
          <InputLabel id={`${id}-add-label`}>Add a model</InputLabel>
          <Select
            labelId={`${id}-add-label`}
            label="Add a model"
            value=""
            disabled={addable.length === 0 && !canAddCustom}
            onChange={(e) => {
              const picked = String(e.target.value);
              if (picked === CUSTOM_MODEL_VALUE) {
                onAddCustom?.((id) => {
                  if (!value.includes(id)) onChange([...value, id]);
                });
              } else if (picked && !value.includes(picked))
                onChange([...value, picked]);
            }}
          >
            {addable.map((m) => (
              <MenuItem
                key={m.id}
                value={m.id}
              >
                {modelOptionLabel(m)}
              </MenuItem>
            ))}
            {canAddCustom && (
              <MenuItem
                value={CUSTOM_MODEL_VALUE}
                sx={{
                  fontStyle: "italic",
                  ...(addable.length > 0
                    ? { borderTop: 1, borderColor: "divider" }
                    : {}),
                }}
              >
                Custom model ID…
              </MenuItem>
            )}
          </Select>
          <FormHelperText>
            {addable.length === 0 && options.length === 0
              ? "The catalog is unavailable, so nothing can be added now. Saved choices are kept."
              : helperText}
          </FormHelperText>
        </FormControl>
      )}
    </Box>
  );
};

export default OrderedModelList;
