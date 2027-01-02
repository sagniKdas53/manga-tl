import React, { useId } from "react";
import Autocomplete, { createFilterOptions } from "@mui/material/Autocomplete";
import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import MenuItem from "@mui/material/MenuItem";
import Paper from "@mui/material/Paper";
import Select from "@mui/material/Select";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import AddIcon from "@mui/icons-material/Add";
import ArrowDownwardIcon from "@mui/icons-material/ArrowDownward";
import ArrowUpwardIcon from "@mui/icons-material/ArrowUpward";
import CloseIcon from "@mui/icons-material/Close";
import { modelPriceLabel } from "../../modelPricing";
import type { ModelEntry } from "../../types";
import { CUSTOM_MODEL_VALUE } from "../../utils/customModels";
import type { ModelNote } from "../../utils/modelSync";
import InfoTip from "./InfoTip";
import { ResetButton } from "./SettingRow";

const groupOf = (m: ModelEntry) =>
  m.id === CUSTOM_MODEL_VALUE
    ? "Not listed"
    : m.custom
      ? "Your custom IDs"
      : m.free
        ? "Free"
        : "Paid";
const GROUPS = ["Free", "Paid", "Your custom IDs", "Not listed"];

const filterModels = createFilterOptions<ModelEntry>({
  stringify: (m) => `${m.name} ${m.id}`,
});

export interface ModelChainProps {
  /** The card's heading, e.g. "Translation". */
  title: string;
  help?: React.ReactNode;
  /** Model IDs in the order they are tried. */
  value: string[];
  onChange: (next: string[]) => void;
  /** The provider's catalog for this task. */
  options: ModelEntry[];
  provider?: {
    label: string;
    value: string;
    options: string[];
    onChange: (provider: string) => void;
  };
  /** The list may not be emptied: its first entry is the stage's model. */
  required?: boolean;
  /** Only one model: picking another replaces it. */
  single?: boolean;
  /** What an empty list means. */
  emptyText?: string;
  /** A line under the rows: what comes next, or why the list is short. */
  footnote?: React.ReactNode;
  /** Why the stage is not used right now; greys the card out. */
  offReason?: string | null;
  /** Entries after the first are not used (fallbacks are switched off). */
  backupsOff?: boolean;
  /** Opens the custom ID dialog, with what was typed. Absent for the local provider. */
  onAddCustom?: (add: (id: string) => void, typed: string) => void;
  /** A badge for an entry its provider no longer lists. */
  noteFor?: (modelId: string) => ModelNote | null;
  /** Set when this scope overrides the inherited models: shows the reset button. */
  onReset?: () => void;
}

/**
 * A stage's models as one ranked list: 1 is used first, 2 when that fails, and so on. Models are
 * added from a searchable list that stays open, so several can be ticked in one go.
 *
 * A saved ID the catalog does not list is kept and marked, never dropped: during a catalog outage
 * the saved choice survives.
 */
const ModelChain: React.FC<ModelChainProps> = ({
  title,
  help,
  value,
  onChange,
  options,
  provider,
  required = false,
  single = false,
  emptyText,
  footnote,
  offReason = null,
  backupsOff = false,
  onAddCustom,
  noteFor,
  onReset,
}) => {
  const titleId = useId();
  const [typed, setTyped] = React.useState("");
  const byId = new Map(options.map((m) => [m.id, m]));
  const entry = (id: string): ModelEntry =>
    byId.get(id) ?? { id, name: id, custom: true };
  const sorted = [...options].sort(
    (a, b) => GROUPS.indexOf(groupOf(a)) - GROUPS.indexOf(groupOf(b)),
  );
  const canAddCustom = Boolean(onAddCustom) && options.length > 0;
  const choices: ModelEntry[] = canAddCustom
    ? [...sorted, { id: CUSTOM_MODEL_VALUE, name: "Custom model ID…" }]
    : sorted;
  const add = (id: string) => {
    if (single) onChange([id]);
    else if (!value.includes(id)) onChange([...value, id]);
  };
  const move = (from: number, to: number) => {
    const next = [...value];
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item);
    onChange(next);
  };
  const off = offReason !== null;

  return (
    <Paper
      variant="outlined"
      role="group"
      aria-labelledby={titleId}
      sx={{ overflow: "hidden" }}
    >
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          gap: 0.5,
          pl: 2,
          pr: 1,
          minHeight: 48,
          bgcolor: "action.hover",
        }}
      >
        <Typography
          id={titleId}
          component="h3"
          variant="subtitle2"
          sx={{ fontWeight: 700 }}
        >
          {title}
        </Typography>
        {help && (
          <InfoTip
            about={title}
            text={help}
          />
        )}
        <Box sx={{ flex: 1 }} />
        {onReset && (
          <ResetButton
            label={title}
            onClick={onReset}
          />
        )}
        {provider && (
          <Select
            size="small"
            variant="standard"
            disableUnderline
            value={
              provider.options.includes(provider.value) ? provider.value : ""
            }
            displayEmpty
            onChange={(e) => provider.onChange(e.target.value)}
            inputProps={{ "aria-label": provider.label }}
            renderValue={(v) => v || "Not available"}
            sx={{ fontSize: "0.875rem", px: 1 }}
          >
            {provider.options.map((p) => (
              <MenuItem
                key={p}
                value={p}
              >
                {p}
              </MenuItem>
            ))}
          </Select>
        )}
      </Box>

      {off ? (
        <Typography
          variant="body2"
          sx={{ px: 2, py: 1.5, color: "text.secondary" }}
        >
          {offReason}
        </Typography>
      ) : (
        <>
          {value.length === 0 && emptyText && (
            <Typography
              variant="body2"
              sx={{ px: 2, py: 1.25, color: "text.secondary" }}
            >
              {emptyText}
            </Typography>
          )}
          {value.length > 0 && (
            <Box
              component="ol"
              aria-label={`${title} models, in order`}
              sx={{ listStyle: "none", m: 0, p: 0 }}
            >
              {value.map((modelId, index) => {
                const model = entry(modelId);
                const listed = byId.has(modelId);
                const note = noteFor?.(modelId);
                return (
                  <Box
                    component="li"
                    key={modelId}
                    sx={{
                      display: "flex",
                      alignItems: "center",
                      gap: 1,
                      pl: 2,
                      pr: 1,
                      minHeight: 44,
                      borderTop: 1,
                      borderColor: "divider",
                      opacity: backupsOff && index > 0 ? 0.5 : 1,
                    }}
                  >
                    {!single && (
                      <Typography
                        variant="body2"
                        sx={{
                          width: 14,
                          flexShrink: 0,
                          fontVariantNumeric: "tabular-nums",
                          color:
                            index === 0 ? "primary.main" : "text.secondary",
                          fontWeight: index === 0 ? 700 : 400,
                        }}
                      >
                        {index + 1}
                      </Typography>
                    )}
                    {/* On a phone the price goes under the name, or it would squeeze it out. */}
                    <Box
                      sx={{
                        flex: 1,
                        minWidth: 0,
                        display: "flex",
                        flexDirection: { xs: "column", sm: "row" },
                        alignItems: { xs: "flex-start", sm: "center" },
                        columnGap: 1,
                        py: 0.5,
                      }}
                    >
                      <Typography
                        variant="body2"
                        noWrap
                        title={modelId}
                        sx={{ flex: 1, minWidth: 0, maxWidth: "100%" }}
                      >
                        {model.name}
                      </Typography>
                      {note ? (
                        <Chip
                          size="small"
                          variant="outlined"
                          label={note.label}
                          color={note.color}
                          title={note.title}
                        />
                      ) : (
                        <Typography
                          variant="caption"
                          noWrap
                          sx={{ color: "text.secondary", flexShrink: 0 }}
                        >
                          {listed
                            ? modelPriceLabel(model)
                            : options.length > 0
                              ? "Not in the catalog"
                              : "Availability unknown"}
                        </Typography>
                      )}
                    </Box>
                    {!single && (
                      <Box sx={{ display: "flex", flexShrink: 0 }}>
                        <IconButton
                          size="small"
                          aria-label={`Move ${modelId} up`}
                          disabled={index === 0}
                          onClick={() => move(index, index - 1)}
                        >
                          <ArrowUpwardIcon sx={{ fontSize: 16 }} />
                        </IconButton>
                        <IconButton
                          size="small"
                          aria-label={`Move ${modelId} down`}
                          disabled={index === value.length - 1}
                          onClick={() => move(index, index + 1)}
                        >
                          <ArrowDownwardIcon sx={{ fontSize: 16 }} />
                        </IconButton>
                        <IconButton
                          size="small"
                          aria-label={`Remove ${modelId}`}
                          disabled={required && value.length === 1}
                          onClick={() =>
                            onChange(value.filter((m) => m !== modelId))
                          }
                        >
                          <CloseIcon sx={{ fontSize: 16 }} />
                        </IconButton>
                      </Box>
                    )}
                  </Box>
                );
              })}
            </Box>
          )}
          {footnote && (
            <Typography
              variant="caption"
              component="p"
              sx={{ px: 2, pb: 1, color: "text.secondary" }}
            >
              {footnote}
            </Typography>
          )}
          <Autocomplete
            multiple
            disableCloseOnSelect={!single}
            disableClearable
            size="small"
            options={choices}
            value={value.map(entry)}
            inputValue={typed}
            onInputChange={(_, next, reason) => {
              // Ticking a model keeps the search, so the next one is a click away. "reset" also comes
              // on every render, as `value` is a new array each time: it would wipe what is typed.
              if (reason === "selectOption" || reason === "reset") return;
              setTyped(next);
            }}
            disabled={options.length === 0}
            isOptionEqualToValue={(a, b) => a.id === b.id}
            getOptionLabel={(m) => m.name}
            getOptionKey={(m) => m.id}
            groupBy={groupOf}
            filterOptions={(list, state) => {
              const found = filterModels(
                list.filter((m) => m.id !== CUSTOM_MODEL_VALUE),
                state,
              );
              const custom = list.find((m) => m.id === CUSTOM_MODEL_VALUE);
              if (!custom) return found;
              const text = state.inputValue.trim();
              return [
                ...found,
                text && found.length === 0
                  ? { ...custom, name: `Use “${text}” as a custom model ID…` }
                  : custom,
              ];
            }}
            // The rows above are the selection; repeating them as chips would say it twice.
            renderValue={() => null}
            onChange={(event, next, reason) => {
              // Backspace in an empty search would silently drop the last model.
              if (reason === "removeOption" && event.type === "keydown") {
                const key = (event as React.KeyboardEvent).key;
                if (key === "Backspace" || key === "Delete") return;
              }
              if (next.some((m) => m.id === CUSTOM_MODEL_VALUE)) {
                onAddCustom?.(add, typed.trim());
                setTyped("");
                return;
              }
              const ids = next.map((m) => m.id);
              if (single) {
                const picked = ids.find((id) => !value.includes(id));
                if (picked) onChange([picked]);
              } else if (ids.length > 0 || !required) {
                onChange(ids);
              }
            }}
            renderOption={({ key, ...props }, m, { selected }) => (
              <Box
                component="li"
                key={key}
                {...props}
                sx={{ gap: 1 }}
              >
                {m.id === CUSTOM_MODEL_VALUE ? (
                  <Typography variant="body2">{m.name}</Typography>
                ) : (
                  <>
                    <Checkbox
                      size="small"
                      checked={selected}
                      tabIndex={-1}
                      disableRipple
                      slotProps={{ input: { "aria-hidden": true } }}
                      sx={{ p: 0 }}
                    />
                    <Typography
                      variant="body2"
                      noWrap
                      title={m.id}
                      sx={{ flex: 1, minWidth: 0 }}
                    >
                      {m.name}
                    </Typography>
                    <Typography
                      variant="caption"
                      sx={{ color: "text.secondary", flexShrink: 0 }}
                    >
                      {modelPriceLabel(m)}
                    </Typography>
                  </>
                )}
              </Box>
            )}
            renderInput={(params) => (
              <TextField
                {...params}
                variant="standard"
                placeholder={
                  options.length === 0
                    ? "No models to choose from right now"
                    : single
                      ? "Change the model"
                      : "Add models"
                }
                slotProps={{
                  ...params.slotProps,
                  input: {
                    ...params.slotProps.input,
                    disableUnderline: true,
                    startAdornment: (
                      <InputAdornment position="start">
                        <AddIcon sx={{ fontSize: 18 }} />
                      </InputAdornment>
                    ),
                  },
                  htmlInput: {
                    ...params.slotProps.htmlInput,
                    "aria-label": single
                      ? `Change the ${title} model`
                      : `Add ${title} models`,
                  },
                }}
              />
            )}
            sx={{
              px: 1.5,
              py: 0.75,
              borderTop: 1,
              borderColor: "divider",
            }}
          />
        </>
      )}
    </Paper>
  );
};

export default ModelChain;
