import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SSEEvent } from "../../components/useNotifications";
import { waitForRedoJob } from "../../utils/redoWait";

/** A notification stream the test drives by hand. */
const stream = () => {
  const listeners = new Set<(event: SSEEvent) => void>();
  return {
    subscribe: (cb: (event: SSEEvent) => void) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    emit: (data: Record<string, unknown>) =>
      listeners.forEach((cb) =>
        cb({ type: "job_update", data: JSON.stringify(data) }),
      ),
    get open() {
      return listeners.size;
    },
  };
};

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("waitForRedoJob", () => {
  it("settles on its own job's event, not on another job's", async () => {
    const sse = stream();
    let started!: (v: { jobId: string }) => void;
    const done = waitForRedoJob({
      subscribe: sse.subscribe,
      start: () => new Promise((r) => (started = r)),
      fetchReceipt: async () => null,
      legacyMatch: () => "COMPLETED",
    });
    started({ jobId: "mine" });
    await flush();
    // The same kind of redo on the same region, from another tab.
    sse.emit({ id: "theirs", status: "COMPLETED", type: "region-redo-tl" });
    sse.emit({ id: "mine", status: "RUNNING" });
    await flush();
    let resolved = false;
    void done.then(() => (resolved = true));
    await flush();
    expect(resolved).toBe(false);
    sse.emit({ id: "mine", status: "FAILED" });
    await expect(done).resolves.toEqual({
      outcome: "done",
      status: "FAILED",
      jobId: "mine",
    });
    expect(sse.open).toBe(0);
  });

  it("keeps an event that arrives before the POST's response", async () => {
    const sse = stream();
    let started!: (v: { jobId: string }) => void;
    const done = waitForRedoJob({
      subscribe: sse.subscribe,
      start: () => new Promise((r) => (started = r)),
      fetchReceipt: async () => null,
      legacyMatch: () => null,
    });
    sse.emit({ id: "j1", status: "COMPLETED" });
    started({ jobId: "j1" });
    await expect(done).resolves.toMatchObject({ status: "COMPLETED" });
  });

  it("rejects and unsubscribes when the redo could not be queued", async () => {
    const sse = stream();
    await expect(
      waitForRedoJob({
        subscribe: sse.subscribe,
        start: async () => {
          throw new Error("refused");
        },
        fetchReceipt: async () => null,
        legacyMatch: () => null,
      }),
    ).rejects.toThrow("refused");
    expect(sse.open).toBe(0);
  });

  describe("with a dropped event", () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it("reads the job's receipt", async () => {
      const sse = stream();
      const fetchReceipt = vi
        .fn()
        .mockResolvedValueOnce({ id: "j1", status: "RUNNING" })
        .mockResolvedValue({ id: "j1", status: "COMPLETED" });
      const done = waitForRedoJob({
        subscribe: sse.subscribe,
        start: async () => ({ jobId: "j1" }),
        fetchReceipt,
        legacyMatch: () => null,
        pollMs: 100,
      });
      await vi.advanceTimersByTimeAsync(250);
      await expect(done).resolves.toMatchObject({ status: "COMPLETED" });
      expect(fetchReceipt).toHaveBeenCalledWith("j1");
    });

    it("gives up waiting, not the job, after the timeout", async () => {
      const sse = stream();
      const done = waitForRedoJob({
        subscribe: sse.subscribe,
        start: async () => ({ jobId: "j1" }),
        fetchReceipt: async () => ({ id: "j1", status: "RUNNING" }),
        legacyMatch: () => null,
        pollMs: 100,
        timeoutMs: 300,
      });
      await vi.advanceTimersByTimeAsync(500);
      await expect(done).resolves.toMatchObject({ outcome: "timeout" });
    });
  });
});
