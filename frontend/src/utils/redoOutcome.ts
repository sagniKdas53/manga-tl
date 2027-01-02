import type { OcrRegion } from "../types";

/** What to tell the user once a region's translation redo has finished, or null for nothing. */
export interface RedoOutcomeNotice {
  title: string;
  message: string;
}

/**
 * The notice for a finished translation redo that produced no new text.
 *
 * It reads the region's failure reason, not `translationFailed`. When the region already had a
 * translation, the backend keeps it and leaves `translationFailed` false -- a refusal must not
 * cost the user the text they had -- while still recording why this redo produced nothing. Gating
 * on `translationFailed` therefore stayed silent in the commonest case: redoing a line that was
 * already translated. The spinner stopped, the text was unchanged, and nothing said why.
 *
 * `jobStatus` is the redo job's final status. A job that FAILED never reached the callback that
 * writes the reason, so whatever reason the region carries belongs to an earlier attempt.
 */
export function redoOutcomeNotice(
  region: OcrRegion | undefined,
  redoType: string,
  jobStatus?: string,
): RedoOutcomeNotice | null {
  if (!region || redoType === "ocr" || jobStatus === "FAILED") return null;
  const why = region.translationFailureReason;
  if (!why) return null;
  const kept =
    !region.translationFailed && (region.translatedText || "").trim() !== "";
  const keptNote = kept ? " The previous translation is kept." : "";
  if (why === "refused") {
    const claim = (region.translationRefusalDetail || "").trim();
    return {
      title: "The model declined this region",
      message:
        "Every model offered for this redo refused to translate it. That is the " +
        "model's own decision — not a fault in the app or the provider, and not a " +
        "verdict on the page: another model often translates it without comment. " +
        "Try a different model, or translate it yourself." +
        keptNote +
        (claim ? ` The model's last stated reason: “${claim}”` : ""),
    };
  }
  if (why === "unreadable") {
    return {
      title: "The model could not read the source",
      message:
        "The model reported it could not make out the characters. Another model will " +
        "usually say the same — Redo OCR, or fix the source text by hand." +
        keptNote,
    };
  }
  if (why === "provider_blocked") {
    return {
      title: "The provider blocked this request",
      message:
        "The provider's own filter stopped the request before any model answered, so " +
        "nothing else on that provider was asked. Type the translation, or keep the original." +
        keptNote,
    };
  }
  if (why === "no_alternate") {
    return {
      title: "No other model to try",
      message:
        "Another model was asked for, but none is eligible: Use Fallback Models is off, or " +
        "no distinct fallback model is configured for this provider. Nothing was sent." +
        keptNote,
    };
  }
  if (why === "delivery_uncertain") {
    return {
      title: "The reply was lost",
      message:
        "The request reached the provider but its reply never arrived, so the call may " +
        "have been charged. It was not sent again on its own; redo it if you want another " +
        "try." +
        keptNote,
    };
  }
  if (why === "unavailable") {
    return {
      title: "No answer from the provider",
      message:
        "Nothing came back — a timeout, a rate limit or a provider error. This " +
        "usually clears on its own; try again." +
        keptNote,
    };
  }
  return null;
}

/** The fields of a `job_update` event (the backend's Job row) the redo listener reads. */
export interface RedoJobUpdate {
  /** The job's ID: what a redo waits on once the backend has returned it. */
  id?: string;
  status?: string;
  type?: string;
  imageId?: string;
  /** The job's payload, a JSON string; a region redo's carries `regionId`. */
  payload?: string | null;
}

/**
 * The final status of *this* redo's job, or null when the event is about anything else.
 *
 * Every job on the image reports through the same stream. Matching on "any region redo on this
 * image" let an OCR redo and a translation redo running side by side (the sidebar allows it: the
 * two buttons have separate busy flags) finish each other: whichever job ended first stopped both
 * spinners and unsubscribed the other listener before its result arrived. So the event must be
 * this redo's kind and name this region. An event without a readable payload is not claimed; the
 * listener's poll still notices the region change.
 */
export function redoJobSettled(
  data: RedoJobUpdate,
  regionId: string,
  redoType: "ocr" | "translation",
  imageId?: string,
): "COMPLETED" | "FAILED" | null {
  const expected = redoType === "ocr" ? "region-redo-ocr" : "region-redo-tl";
  if (data.type !== expected) return null;
  if (imageId && data.imageId && data.imageId !== imageId) return null;
  let named: unknown;
  try {
    named = data.payload
      ? (JSON.parse(data.payload) as { regionId?: unknown }).regionId
      : undefined;
  } catch {
    return null;
  }
  if (named !== regionId) return null;
  // The job table's only terminal states. A redo abandoned some other way (queue paused, lease
  // never reclaimed) reports nothing, which is what the poll is for.
  if (data.status === "COMPLETED" || data.status === "FAILED")
    return data.status;
  return null;
}

/** A job's terminal statuses. NEEDS_REVIEW is a finished run with explained manual work. */
const TERMINAL_JOB_STATUSES = new Set(["COMPLETED", "FAILED", "NEEDS_REVIEW"]);

/**
 * The final status of the redo whose job ID the backend returned, from a `job_update` event or a
 * `GET /api/jobs/{id}` receipt, or null when it is about another job or not finished.
 *
 * The ID is the only match (refusal plan §7): no "latest job on this region" and no text diff, so
 * two redos of the same kind on the same region, from two tabs, never settle each other's wait.
 */
export function redoReceiptSettled(
  data: { id?: string | null; status?: string | null },
  jobId: string,
): string | null {
  if (!data || data.id !== jobId) return null;
  return data.status && TERMINAL_JOB_STATUSES.has(data.status)
    ? data.status
    : null;
}
