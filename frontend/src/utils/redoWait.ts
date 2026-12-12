import type { SSEEvent } from "../components/useNotifications";
import { redoReceiptSettled, type RedoJobUpdate } from "./redoOutcome";

export interface RedoWaitResult {
  outcome: "done" | "timeout";
  /** The job's final status, from its event or its receipt. */
  status?: string;
  jobId: string | null;
}

export interface RedoWaitDeps {
  subscribe: (callback: (event: SSEEvent) => void) => () => void;
  /** POST the redo. Resolves with the job ID the backend returned; throws when it was refused. */
  start: () => Promise<{ jobId: string | null }>;
  /** `GET /api/jobs/{id}`: the receipt, or null when it could not be read. */
  fetchReceipt: (jobId: string) => Promise<RedoJobUpdate | null>;
  /** For a backend that answered without an ID: match an event by kind and region instead. */
  legacyMatch: (data: RedoJobUpdate) => string | null;
  pollMs?: number;
  timeoutMs?: number;
}

/**
 * Start a region redo and wait for *its* job (refusal plan §7, receipt contract).
 *
 * The wait is keyed by the job ID the backend returns once the row is inserted. Not the clock,
 * not "the latest job on the region" and not a text diff: a redo that keeps the previous text and
 * a same-kind redo of the same region from another tab both look identical to those.
 *
 * It subscribes before the POST, because a fast job can report back before the POST's response
 * arrives: events are buffered until the ID is known, then replayed. The receipt is polled as well,
 * for an event that never arrives. Rejects, with the subscription closed, when the POST fails.
 */
export function waitForRedoJob(deps: RedoWaitDeps): Promise<RedoWaitResult> {
  const pollMs = deps.pollMs ?? 1500;
  const timeoutMs = deps.timeoutMs ?? 120_000;
  return new Promise<RedoWaitResult>((resolve, reject) => {
    let settled = false;
    let idKnown = false;
    let jobId: string | null = null;
    let interval: ReturnType<typeof setInterval> | undefined;
    const buffered: RedoJobUpdate[] = [];
    // Declared before `finish` reads it, so a synchronous replay cannot hit its dead zone.
    const sub: { unsubscribe?: () => void } = {};

    const finish = (outcome: "done" | "timeout", status?: string) => {
      if (settled) return;
      settled = true;
      if (interval !== undefined) clearInterval(interval);
      sub.unsubscribe?.();
      resolve({ outcome, status, jobId });
    };

    const onUpdate = (data: RedoJobUpdate) => {
      if (settled) return;
      if (!idKnown) {
        buffered.push(data);
        return;
      }
      const status = jobId
        ? redoReceiptSettled(data, jobId)
        : deps.legacyMatch(data);
      if (status) finish("done", status);
    };

    sub.unsubscribe = deps.subscribe((event) => {
      if (event.type !== "job_update") return;
      try {
        onUpdate(JSON.parse(event.data) as RedoJobUpdate);
      } catch (err) {
        console.error("Failed to parse job_update during redo", err);
      }
    });

    deps
      .start()
      .then(({ jobId: id }) => {
        jobId = id;
        idKnown = true;
        for (const data of buffered.splice(0)) onUpdate(data);
        if (settled) return;
        const startedAt = Date.now();
        interval = setInterval(() => {
          if (Date.now() - startedAt > timeoutMs) {
            finish("timeout");
            return;
          }
          if (!jobId) return;
          const id = jobId;
          deps
            .fetchReceipt(id)
            .then((receipt) => {
              const status = receipt ? redoReceiptSettled(receipt, id) : null;
              if (status) finish("done", status);
            })
            .catch((err) =>
              console.error("Polling the redo's receipt failed:", err),
            );
        }, pollMs);
      })
      .catch((err) => {
        settled = true;
        sub.unsubscribe?.();
        reject(err);
      });
  });
}
