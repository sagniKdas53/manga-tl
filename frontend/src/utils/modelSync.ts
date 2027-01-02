import { useCallback, useEffect, useState } from "react";
import { safeFetch } from "../utils";

/** Where a model is named (`GET /api/settings/models`). */
export interface ModelUse {
  scope: "settings" | "series" | "chapter";
  seriesId?: string;
  chapterId?: string;
  /** "Settings", the series title, or "<series title>, chapter <n>". */
  name: string;
  /** The setting's key, e.g. `tlModel` or `ocrFallbackModels`. */
  field: string;
  /** e.g. "translation model". */
  label: string;
}

/** A model a setting names that its provider's live catalog no longer lists. */
export interface MissingModel {
  provider: string;
  model: string;
  missingSince: string;
  /** When its fallback takes its place, while it is only missing. */
  retiresAt: string | null;
  retiredAt: string | null;
  /** Custom IDs are reported, never changed. */
  custom: boolean;
  uses: ModelUse[];
}

export interface CatalogRefreshReport {
  refreshedAt?: string;
  ok?: boolean;
  error?: string;
  changes?: string[];
  liveModelCounts?: Record<string, number>;
}

export interface ModelCheckReport {
  checkedAt?: string;
  ok?: boolean;
  error?: string;
  actions?: {
    kind: string;
    model: string;
    replacement?: string;
    use: ModelUse;
  }[];
  /** Empty fallback lists the check filled with free models. */
  filled?: { provider: string; models: string[]; use: ModelUse }[];
}

/** Model sync (#440): what the Settings page shows. */
export interface ModelSyncStatus {
  catalogRefresh: CatalogRefreshReport | null;
  lastCheck: ModelCheckReport | null;
  live: Record<string, { fetchedAt: string; count: number }>;
  retireAfterHours: number;
  models: MissingModel[];
}

export interface ModelNote {
  label: string;
  color: "warning" | "error" | "default";
  title: string;
}

/** A provider's display name. */
export const providerName = (provider: string) =>
  provider === "openrouter"
    ? "OpenRouter"
    : provider === "nvidia"
      ? "NVIDIA"
      : provider;

const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** What the last check changed, in one line; null when it changed nothing. */
export const syncChanges = (
  check: ModelCheckReport | null | undefined,
): string | null => {
  const actions = check?.actions ?? [];
  const replaced = actions.filter((a) => a.kind === "promoted").length;
  const removed = actions.filter((a) => a.kind === "removed").length;
  const needs = actions.filter((a) => a.kind === "needsModel").length;
  const filled = check?.filled?.length ?? 0;
  const parts = [
    replaced > 0 ? `${count(replaced, "model")} replaced` : "",
    filled > 0 ? `${count(filled, "empty list")} filled` : "",
    removed > 0 ? `${count(removed, "fallback")} removed` : "",
    needs > 0 ? `${count(needs, "model")} for you to pick` : "",
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(", ") : null;
};

const formatTime = (iso: string) =>
  new Date(iso).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });

/** The badge for `model` on `provider`, or null when it is listed (or unknown). */
export const modelNote = (
  status: ModelSyncStatus | null | undefined,
  provider: string | undefined,
  model: string | undefined,
): ModelNote | null => {
  if (!status || !provider || !model) return null;
  const entry = (status.models ?? []).find(
    (m) =>
      m.provider === provider.trim().toLowerCase() && m.model === model.trim(),
  );
  if (!entry) return null;
  if (entry.custom) {
    return {
      label: "Not listed",
      color: "default",
      title: `${providerName(entry.provider)} does not list this custom ID. It is never changed automatically.`,
    };
  }
  if (entry.retiredAt) {
    return {
      label: "Retired",
      color: "error",
      title: `${providerName(entry.provider)} has not listed it since ${formatTime(entry.missingSince)}. Pick another model.`,
    };
  }
  return {
    label: "Not listed",
    color: "warning",
    title: entry.retiresAt
      ? `${providerName(entry.provider)} stopped listing it on ${formatTime(entry.missingSince)}. If it is still missing on ${formatTime(entry.retiresAt)}, its fallback takes its place.`
      : `${providerName(entry.provider)} stopped listing it.`,
  };
};

export { formatTime as formatSyncTime };

/** The answer as a status, or null when it is not one (an old backend, an error page). */
const asStatus = (data: unknown): ModelSyncStatus | null => {
  const raw = data as Partial<ModelSyncStatus> | null;
  if (!raw || !Array.isArray(raw.models)) return null;
  return {
    catalogRefresh: raw.catalogRefresh ?? null,
    lastCheck: raw.lastCheck ?? null,
    live: raw.live ?? {},
    retireAfterHours: raw.retireAfterHours ?? 48,
    models: raw.models,
  };
};

const authHeaders = (token?: string | null): Record<string, string> =>
  token ? { Authorization: `Bearer ${token}` } : {};

/** Loads the model sync status once `enabled`; `sync` runs "Sync models now". */
export const useModelSyncStatus = (
  token: string | null | undefined,
  enabled: boolean,
) => {
  const [status, setStatus] = useState<ModelSyncStatus | null>(null);
  const [syncing, setSyncing] = useState(false);

  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    safeFetch("/api/settings/models", { headers: authHeaders(token) })
      .then((res) => (res.ok ? res.json() : null))
      .then((data: unknown) => {
        const parsed = asStatus(data);
        if (!cancelled && parsed) setStatus(parsed);
      })
      .catch(() => {
        /* the badges are extra: without them the lists still work */
      });
    return () => {
      cancelled = true;
    };
  }, [token, enabled]);

  /** Resolves with the new status, or rejects with the server's reason. */
  const sync = useCallback(async (): Promise<ModelSyncStatus> => {
    setSyncing(true);
    try {
      const res = await safeFetch("/api/settings/models/sync", {
        method: "POST",
        headers: authHeaders(token),
      });
      if (!res.ok) {
        let detail = `Sync failed (${res.status})`;
        try {
          const body = await res.json();
          detail = body.detail || body.message || detail;
        } catch {
          /* keep the status line */
        }
        throw new Error(detail);
      }
      const data = asStatus(await res.json());
      if (!data) throw new Error("The server answered without a model status");
      setStatus(data);
      return data;
    } finally {
      setSyncing(false);
    }
  }, [token]);

  return { status, syncing, sync };
};
