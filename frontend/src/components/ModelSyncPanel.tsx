import React from "react";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import SyncIcon from "@mui/icons-material/Sync";
import {
  formatSyncTime,
  providerName,
  type MissingModel,
  type ModelSyncStatus,
} from "../utils/modelSync";

/** What happens next to a model its provider stopped listing. */
const nextStep = (m: MissingModel) => {
  if (m.custom) return "Your custom ID, so it is left as it is.";
  if (m.retiredAt) return "No replacement was found: pick another model.";
  return m.retiresAt
    ? `Replaced on ${formatSyncTime(m.retiresAt)}, or now with Sync models now.`
    : "";
};

/**
 * Model sync (#440) in System Settings: when the provider catalogs were last refreshed, "Sync
 * models now", and the models in use that a provider no longer lists. Silent when there are none.
 */
const ModelSyncPanel: React.FC<{
  status: ModelSyncStatus | null;
  syncing: boolean;
  /** Absent for a viewer, who cannot start a sync. */
  onSync?: () => void;
}> = ({ status, syncing, onSync }) => {
  const refresh = status?.catalogRefresh;
  const live = status ? Object.entries(status.live) : [];
  const failed = refresh?.refreshedAt && refresh.ok === false;
  return (
    <Box
      role="region"
      aria-label="Model catalog"
    >
      <Box sx={{ display: "flex", alignItems: "center", gap: 2, mb: 1 }}>
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Typography variant="body2">
            {!status
              ? "Loading…"
              : refresh?.refreshedAt
                ? `${failed ? "Last sync failed" : "Synced"} ${formatSyncTime(refresh.refreshedAt)}`
                : "Not synced yet"}
          </Typography>
          {live.length > 0 && (
            <Typography
              variant="caption"
              component="p"
              sx={{ color: "text.secondary" }}
            >
              {live
                .map(
                  ([provider, entry]) =>
                    `${entry.count} ${providerName(provider)} models`,
                )
                .join(", ")}
            </Typography>
          )}
        </Box>
        {onSync && (
          <Button
            variant="outlined"
            size="small"
            onClick={onSync}
            loading={syncing}
            loadingPosition="start"
            startIcon={<SyncIcon />}
          >
            Sync models now
          </Button>
        )}
      </Box>
      {failed && (
        <Alert
          severity="error"
          sx={{ mb: 1 }}
        >
          {refresh.error ?? "Unknown error"}
        </Alert>
      )}
      {status && status.models.length > 0 && (
        <Box
          component="ul"
          aria-label="Models no longer listed"
          sx={{ listStyle: "none", m: 0, p: 0 }}
        >
          {status.models.map((m) => (
            <Alert
              component="li"
              key={`${m.provider}|${m.model}`}
              severity={m.custom ? "info" : m.retiredAt ? "error" : "warning"}
              sx={{ mb: 1 }}
            >
              <strong>{m.model}</strong> is no longer listed by{" "}
              {providerName(m.provider)}. {nextStep(m)}
              {m.uses.length > 0 && (
                <Typography
                  variant="caption"
                  component="p"
                >
                  {m.uses.map((u) => `${u.name}: ${u.label}`).join("; ")}
                </Typography>
              )}
            </Alert>
          ))}
        </Box>
      )}
    </Box>
  );
};

export default ModelSyncPanel;
