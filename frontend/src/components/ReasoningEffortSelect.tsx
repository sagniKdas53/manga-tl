import type { ModelEntry } from "../types";
import { effortLabel, stageEfforts } from "../utils/reasoningEfforts";
import { SelectRow } from "./settings/SettingRow";

interface Props {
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
  label,
  value,
  models,
  onChange,
}: Props) {
  const efforts = stageEfforts(models);
  const unlisted = value !== "" && !efforts.includes(value);
  const disabled = efforts.length === 0 && !unlisted;
  return (
    <SelectRow
      label={label}
      help="How long the model thinks before answering. Higher costs more output tokens. A model without the chosen level uses the nearest one below it."
      note={
        disabled
          ? "These models have no reasoning setting."
          : unlisted
            ? `These models do not list ${effortLabel(value)}; the nearest level below it is used.`
            : undefined
      }
      disabled={disabled}
      value={value}
      options={[
        { value: "", label: "Model default" },
        ...efforts.map((e) => ({ value: e, label: effortLabel(e) })),
        ...(unlisted
          ? [{ value, label: `${effortLabel(value)} (not listed)` }]
          : []),
      ]}
      onChange={onChange}
    />
  );
}
