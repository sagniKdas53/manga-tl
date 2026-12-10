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
