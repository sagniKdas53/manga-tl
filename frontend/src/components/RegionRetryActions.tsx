import React from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Collapse from "@mui/material/Collapse";
import Typography from "@mui/material/Typography";
import ExpandLessIcon from "@mui/icons-material/ExpandLess";
import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import type {
  AlternateAvailability,
  RedoOptions,
} from "../utils/retryAvailability";

interface Variant {
  key: "bare" | "fallback" | "bare-fallback";
  label: string;
  description: string;
  options: RedoOptions;
  needsAlternate: boolean;
}

const VARIANTS: Variant[] = [
  {
    key: "bare",
    label: "No context",
    description:
      "Translate this region from its own source text alone, on the chapter's model: no page " +
      "context, no series metadata. One request.",
    options: { bareContext: true },
    needsAlternate: false,
  },
  {
    key: "fallback",
    label: "Fallback model",
    description:
      "Skip the chapter's model and ask the first fallback model, with the page's context. If " +
      "it declines, the same model is asked once without context.",
    options: { startAtFallback: true },
    needsAlternate: true,
  },
  {
    key: "bare-fallback",
    label: "No context + fallback",
    description:
      "One request to the first fallback model, with the region's own source text alone.",
    options: { bareContext: true, startAtFallback: true },
    needsAlternate: true,
  },
];

/**
 * "More retry options" for one OCR region: the corners of the two redo switches (refusal plan §7).
 *
 * Shared by the Element Inspector and the Region Inspector, so both send the same flags and
 * explain the same disabled states. Bound to one region ID, never to the first region of a
 * conversation. When the issue card already shows "Try another model", the fallback-only variant
 * is left out here rather than drawn twice. A variant that needs a fallback model and cannot run
 * is still drawn, disabled, with its reason as visible text so keyboard and touch users can read
 * it; a disabled click sends nothing.
 */
const RegionRetryActions: React.FC<{
  regionId: string;
  /** Shown in the heading when a conversation lists several regions ("#3"). */
  regionLabel?: string;
  alternate: AlternateAvailability;
  busy: boolean;
  /** "Try another model" is already on screen for this region. */
  hideFallbackOnly?: boolean;
  onRedo: (options: RedoOptions) => void;
}> = ({
  regionId,
  regionLabel,
  alternate,
  busy,
  hideFallbackOnly = false,
  onRedo,
}) => {
  const [open, setOpen] = React.useState(false);
  const panelId = `retry-options-${regionId}`;
  const reasonId = `retry-options-${regionId}-reason`;
  const variants = VARIANTS.filter(
    (v) => !(hideFallbackOnly && v.key === "fallback"),
  );
  const anyBlocked = variants.some(
    (v) => v.needsAlternate && !alternate.available,
  );
  const heading = regionLabel
    ? `More retry options for ${regionLabel}`
    : "More retry options";

  return (
    <Box sx={{ mt: 1 }}>
      <Button
        fullWidth
        variant="text"
        size="small"
        aria-expanded={open}
        aria-controls={panelId}
        onClick={() => setOpen((v) => !v)}
        endIcon={
          open ? (
            <ExpandLessIcon fontSize="small" />
          ) : (
            <ExpandMoreIcon fontSize="small" />
          )
        }
        sx={{
          justifyContent: "space-between",
          textTransform: "none",
          fontSize: "12px",
          fontWeight: 600,
          color: "var(--text-muted)",
          px: 0.5,
        }}
      >
        {heading}
      </Button>
      {/* unmountOnExit: a collapsed Collapse keeps its children mounted, so without it these
       * stay in the DOM as tab stops behind a shut row. */}
      <Collapse
        in={open}
        unmountOnExit
      >
        <Box
          id={panelId}
          role="group"
          aria-label={heading}
          sx={{ display: "flex", flexDirection: "column", gap: 0.75, mt: 0.5 }}
        >
          {variants.map((variant) => {
            const blocked = variant.needsAlternate && !alternate.available;
            return (
              <Box key={variant.key}>
                <Button
                  fullWidth
                  variant="outlined"
                  size="small"
                  disabled={busy || blocked}
                  aria-describedby={blocked ? reasonId : undefined}
                  title={variant.description}
                  onClick={() => onRedo(variant.options)}
                  sx={{
                    justifyContent: "center",
                    fontSize: "11px",
                    height: "32px",
                    textTransform: "none",
                  }}
                >
                  {variant.label}
                </Button>
              </Box>
            );
          })}
          {anyBlocked && (
            <Typography
              id={reasonId}
              component="p"
              sx={{
                fontSize: "11px",
                lineHeight: 1.45,
                color: "var(--text-muted)",
                m: 0,
              }}
            >
              Fallback retries are unavailable: {alternate.reason}
            </Typography>
          )}
        </Box>
      </Collapse>
    </Box>
  );
};

export default RegionRetryActions;
