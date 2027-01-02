import React, { useId } from "react";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import RestartAltIcon from "@mui/icons-material/RestartAlt";
import InfoTip from "./InfoTip";

/** Puts a field of a series or chapter back to the value it inherits. */
export const ResetButton: React.FC<{ label: string; onClick: () => void }> = ({
  label,
  onClick,
}) => (
  <Tooltip title="Use the inherited value">
    <IconButton
      size="small"
      aria-label={`Clear ${label} override`}
      onClick={onClick}
    >
      <RestartAltIcon fontSize="small" />
    </IconButton>
  </Tooltip>
);

interface RowProps {
  label: string;
  /** What the setting does, behind the info icon. */
  help?: React.ReactNode;
  /** A short line that matters right now (a limit, a reason it is off). Keep it rare. */
  note?: React.ReactNode;
  disabled?: boolean;
  /** Set when this scope overrides an inherited value: shows the reset button. */
  onReset?: () => void;
}

/** One setting: its name on the left, its control on the right. */
const SettingRow: React.FC<
  RowProps & {
    children: (ids: { id: string; labelId: string }) => React.ReactNode;
  }
> = ({ label, help, note, disabled, onReset, children }) => {
  const id = useId();
  const labelId = `${id}-label`;
  return (
    <Box
      sx={{
        display: "flex",
        alignItems: "center",
        gap: 1,
        minHeight: 48,
        py: 0.5,
      }}
    >
      <Box sx={{ flex: 1, minWidth: 0 }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 0.25 }}>
          <Typography
            component="label"
            id={labelId}
            htmlFor={id}
            variant="body2"
            sx={{
              color: disabled ? "text.disabled" : "text.primary",
              fontWeight: onReset ? 700 : 400,
            }}
          >
            {label}
          </Typography>
          {help && (
            <InfoTip
              about={label}
              text={help}
            />
          )}
        </Box>
        {note && (
          <Typography
            variant="caption"
            component="p"
            sx={{ color: "text.secondary" }}
          >
            {note}
          </Typography>
        )}
      </Box>
      {onReset && (
        <ResetButton
          label={label}
          onClick={onReset}
        />
      )}
      {children({ id, labelId })}
    </Box>
  );
};

export const SwitchRow: React.FC<
  RowProps & { checked: boolean; onChange: (checked: boolean) => void }
> = ({ checked, onChange, ...row }) => (
  <SettingRow {...row}>
    {({ id }) => (
      <Switch
        id={id}
        checked={checked}
        disabled={row.disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
    )}
  </SettingRow>
);

export const SelectRow: React.FC<
  RowProps & {
    value: string;
    options: readonly { value: string; label: string; disabled?: boolean }[];
    onChange: (value: string) => void;
  }
> = ({ value, options, onChange, ...row }) => (
  <SettingRow {...row}>
    {({ id, labelId }) => (
      <Select
        size="small"
        id={id}
        labelId={labelId}
        value={value}
        displayEmpty
        disabled={row.disabled}
        onChange={(e) => onChange(e.target.value)}
        sx={{ width: { xs: 168, sm: 232 }, flexShrink: 0 }}
      >
        {options.map((o) => (
          <MenuItem
            key={o.value}
            value={o.value}
            disabled={o.disabled}
          >
            {o.label}
          </MenuItem>
        ))}
      </Select>
    )}
  </SettingRow>
);

export const NumberRow: React.FC<
  RowProps & {
    value: number;
    min: number;
    max: number;
    step?: number;
    unit?: string;
    /** Called with the typed number, already held under `max`; `min` is applied on blur. */
    onChange: (value: number) => void;
  }
> = ({ value, min, max, step = 1, unit, onChange, ...row }) => (
  <SettingRow {...row}>
    {({ id }) => (
      <TextField
        id={id}
        size="small"
        type="number"
        value={value}
        disabled={row.disabled}
        // The ceiling while typing, the floor on blur: a floor per keystroke turns the "0" of
        // "0.3" into the minimum, and the number can never be typed.
        onChange={(e) => {
          const parsed = parseFloat(e.target.value);
          if (Number.isFinite(parsed)) onChange(Math.min(max, parsed));
        }}
        onBlur={() => {
          const whole = step >= 1 ? Math.round(value) : value;
          const fitted = Math.max(min, whole);
          if (fitted !== value) onChange(fitted);
        }}
        sx={{ width: 112, flexShrink: 0 }}
        slotProps={{
          htmlInput: { min, max, step },
          input: unit
            ? {
                endAdornment: (
                  <InputAdornment position="end">{unit}</InputAdornment>
                ),
              }
            : undefined,
        }}
      />
    )}
  </SettingRow>
);

export default SettingRow;
