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
