import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import ModelSyncPanel from "../../components/ModelSyncPanel";
import type { ModelSyncStatus } from "../../utils/modelSync";

const status: ModelSyncStatus = {
  catalogRefresh: { refreshedAt: "2026-12-17T03:00:00Z", ok: true },
  lastCheck: { checkedAt: "2026-12-17T03:00:05Z", ok: true },
  live: { openrouter: { fetchedAt: "2026-12-17T03:00:00Z", count: 345 } },
  retireAfterHours: 48,
  models: [
    {
      provider: "openrouter",
      model: "gone/model:free",
      missingSince: "2026-12-16T03:00:00Z",
      retiresAt: "2026-12-18T03:00:00Z",
      retiredAt: null,
      custom: false,
      uses: [
        {
          scope: "settings",
          name: "Settings",
          field: "tlModel",
          label: "translation model",
        },
        {
          scope: "series",
          seriesId: "s1",
          name: "Series A",
          field: "ocrFallbackModels",
          label: "OCR fallback list",
        },
      ],
    },
  ],
};

describe("ModelSyncPanel", () => {
  it("shows the last refresh, each missing model and where it is used", () => {
    render(
      <ModelSyncPanel
        status={status}
        syncing={false}
        onSync={vi.fn()}
      />,
    );
    expect(screen.getByText(/345 OpenRouter models/)).toBeInTheDocument();
    const list = screen.getByRole("list", {
      name: "Models no longer listed",
    });
    expect(list).toHaveTextContent("gone/model:free (OpenRouter)");
    expect(list).toHaveTextContent(
      "Used as: translation model in Settings; OCR fallback list in Series A.",
    );
    expect(within(list).getByText("Not listed")).toBeInTheDocument();
  });

  it("runs a sync, and shows that one is running", () => {
    const onSync = vi.fn();
    const { rerender } = render(
      <ModelSyncPanel
        status={{ ...status, models: [] }}
        syncing={false}
        onSync={onSync}
      />,
    );
    expect(
      screen.getByText("Every model in use is listed by its provider."),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Sync models now" }));
    expect(onSync).toHaveBeenCalledTimes(1);
    rerender(
      <ModelSyncPanel
        status={status}
        syncing
        onSync={onSync}
      />,
    );
    expect(screen.getByRole("button", { name: "Syncing…" })).toBeDisabled();
  });

  it("says when the last refresh failed", () => {
    render(
      <ModelSyncPanel
        status={{
          ...status,
          catalogRefresh: {
            refreshedAt: "2026-12-17T03:00:00Z",
            ok: false,
            error: "timeout",
          },
        }}
        syncing={false}
      />,
    );
    expect(
      screen.getByText(/Last refresh failed.*timeout/),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
  });
});
