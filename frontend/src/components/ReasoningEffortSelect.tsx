import FormControl from "@mui/material/FormControl";
import FormHelperText from "@mui/material/FormHelperText";
import InputLabel from "@mui/material/InputLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import type { ModelEntry } from "../types";
import { effortLabel, stageEfforts } from "../utils/reasoningEfforts";

interface Props {
  id: string;
  label: string;
  /** The saved effort, or "" for the model's default. */
  value: string;
  /** The catalog entries of the models this stage may call (undefined when not catalogued). */
  models: (ModelEntry | undefined)[];
  onChange: (effort: string) => void;
}

/**
 * Refusal plan §6: a stage's reasoning effort, offered from the published capability of every
 * model the stage can call (primary and alternates). With none that reasons, only "Model default"
 * is offered and the control is disabled; a saved effort no model lists stays visible so a save
 * keeps it.
 */
export default function ReasoningEffortSelect({
  id,
  label,
  value,
  models,
  onChange,
}: Props) {
  const efforts = stageEfforts(models);
  const unlisted = value !== "" && !efforts.includes(value);
  const disabled = efforts.length === 0 && !unlisted;
  const labelId = `${id}-label`;
  let helper =
    "Applies to the stage's model and its alternates where they publish reasoning controls; an effort a model lacks moves to the nearest one below it, and a model that must reason is never turned off. Higher efforts spend more output tokens.";
  if (disabled) {
    helper =
      "None of this stage's models publishes reasoning controls, so their defaults are used.";
  } else if (unlisted) {
    helper = `This stage's models do not list ${effortLabel(value)}; the nearest supported effort below it is used.`;
  }
  return (
    <FormControl
      fullWidth
      size="small"
      disabled={disabled}
    >
      <InputLabel id={labelId}>{label}</InputLabel>
      <Select
        labelId={labelId}
        id={id}
        value={value}
        label={label}
        onChange={(e) => onChange(e.target.value)}
      >
        <MenuItem value="">Model default</MenuItem>
        {efforts.map((effort) => (
          <MenuItem
            key={effort}
            value={effort}
          >
            {effortLabel(effort)}
          </MenuItem>
        ))}
        {unlisted && (
          <MenuItem value={value}>{effortLabel(value)} (not listed)</MenuItem>
        )}
      </Select>
      <FormHelperText>{helper}</FormHelperText>
    </FormControl>
  );
}
