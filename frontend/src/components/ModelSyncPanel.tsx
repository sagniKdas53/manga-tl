import React from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import CircularProgress from "@mui/material/CircularProgress";
import Typography from "@mui/material/Typography";
import {
  formatSyncTime,
  modelNote,
  providerName,
  type ModelSyncStatus,
} from "../utils/modelSync";

/**
 * Model sync (#440) in System Settings: when the provider catalogs were last refreshed, every
 * model a setting names that a provider no longer lists (with where it is named), and
 * "Sync models now".
 */
const ModelSyncPanel: React.FC<{
  status: ModelSyncStatus | null;
  syncing: boolean;
  /** Absent for a viewer, who cannot start a sync. */
  onSync?: () => void;
}> = ({ status, syncing, onSync }) => {
  const refresh = status?.catalogRefresh;
  const live = status ? Object.entries(status.live) : [];
  const hours = status?.retireAfterHours ?? 48;
  return (
    <Box
      role="region"
      aria-label="Model catalog"
    >
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          gap: 1,
          flexWrap: "wrap",
          mb: 0.5,
        }}
      >
        <Typography
          variant="body2"
          sx={{ flex: 1, minWidth: 200 }}
        >
          {!status
            ? "Loading the model catalog status…"
            : !refresh?.refreshedAt
              ? "The provider catalogs have not been refreshed yet."
              : refresh.ok === false
                ? `Last refresh failed (${formatSyncTime(refresh.refreshedAt)}): ${refresh.error ?? "unknown error"}`
                : `Last refreshed ${formatSyncTime(refresh.refreshedAt)}${
                    live.length > 0
                      ? `: ${live
                          .map(
                            ([provider, entry]) =>
                              `${entry.count} ${providerName(provider)} models`,
                          )
                          .join(", ")}`
                      : ""
                  }.`}
        </Typography>
        {onSync && (
          <Button
            size="small"
            variant="outlined"
            onClick={onSync}
            disabled={syncing}
            startIcon={syncing ? <CircularProgress size={14} /> : undefined}
          >
            {syncing ? "Syncing…" : "Sync models now"}
          </Button>
        )}
      </Box>
      <Typography
        variant="caption"
        component="p"
        sx={{ color: "text.secondary", mb: 0.5 }}
      >
        The catalogs refresh daily. A model a provider stops listing is replaced
        by the next model in its fallback list after {hours} hours; where there
        is none, you are asked to pick one. Past jobs and exports keep the
        model&apos;s name.
      </Typography>
      {status && status.models.length === 0 && (
        <Typography
          variant="body2"
          sx={{ color: "text.secondary" }}
        >
          Every model in use is listed by its provider.
        </Typography>
      )}
      {status && status.models.length > 0 && (
        <Box
          component="ul"
          aria-label="Models no longer listed"
          sx={{ m: 0, pl: 2.5 }}
        >
          {status.models.map((m) => {
            const note = modelNote(status, m.provider, m.model);
            return (
              <Box
                component="li"
                key={`${m.provider}|${m.model}`}
                sx={{ fontSize: "12px", mb: 0.5 }}
              >
                <Box
                  sx={{
                    display: "flex",
                    alignItems: "center",
                    gap: 0.5,
                    flexWrap: "wrap",
                  }}
                >
                  <Box
                    component="span"
                    sx={{ wordBreak: "break-all" }}
                  >
                    {m.model} ({providerName(m.provider)})
                  </Box>
                  {note && (
                    <Chip
                      size="small"
                      variant="outlined"
                      label={note.label}
                      color={note.color}
                      title={note.title}
                    />
                  )}
                </Box>
                <Box
                  component="span"
                  sx={{ color: "text.secondary" }}
                >
                  {m.custom
                    ? "Custom ID, left as it is. "
                    : m.retiredAt
                      ? "Retired. "
                      : m.retiresAt
                        ? `Replaced on ${formatSyncTime(m.retiresAt)} if still missing. `
                        : ""}
                  {m.uses.length === 0
                    ? "No setting uses it any more."
                    : `Used as: ${m.uses
                        .map((u) => `${u.label} in ${u.name}`)
                        .join("; ")}.`}
                </Box>
              </Box>
            );
          })}
        </Box>
      )}
    </Box>
  );
};

export default ModelSyncPanel;
