import { describe, expect, it } from "vitest";
import type { OcrRegion } from "../../types";
import { redoOutcomeNotice } from "../../utils/redoOutcome";

const region = (over: Partial<OcrRegion> = {}): OcrRegion =>
  ({
    id: "r1",
    text: "あいうえお",
    translatedText: "A line that was already translated",
    detectedLanguage: "ja",
    confidence: 1,
    rotation: 0,
    bboxX: 0,
    bboxY: 0,
    bboxW: 10,
    bboxH: 10,
    panelReadingOrder: 1,
    bubbleReadingOrder: 1,
    translationFailed: false,
    ...over,
  }) as OcrRegion;

describe("the notice after a translation redo", () => {
  it("speaks up when a refused redo kept the previous translation", () => {
    // The commonest case, and the one a `translationFailed` gate missed: the backend keeps the
    // old text, so the region is not "failed", but this redo was still refused.
    const notice = redoOutcomeNotice(
      region({
        translationFailureReason: "refused",
        translationRefusalDetail: "its words",
      }),
      "translation",
      "COMPLETED",
    );
    expect(notice?.title).toBe("The model declined this region");
    expect(notice?.message).toContain("The previous translation is kept.");
    expect(notice?.message).toContain("last stated reason: “its words”");
  });

  it("does not claim text was kept when there was none", () => {
    const notice = redoOutcomeNotice(
      region({
        translatedText: null,
        translationFailed: true,
        translationFailureReason: "refused",
      }),
      "translation",
      "COMPLETED",
    );
    expect(notice?.message).not.toContain("kept");
  });

  it("names the other two kinds of nothing", () => {
    expect(
      redoOutcomeNotice(
        region({ translationFailureReason: "unreadable" }),
        "translation",
      )?.title,
    ).toBe("The model could not read the source");
    expect(
      redoOutcomeNotice(
        region({ translationFailureReason: "unavailable" }),
        "translation",
      )?.title,
    ).toBe("No answer from the provider");
  });

  it("stays quiet when the redo produced text", () => {
    expect(redoOutcomeNotice(region(), "translation", "COMPLETED")).toBeNull();
  });

  it("stays quiet after an OCR redo, which writes no translation reason", () => {
    expect(
      redoOutcomeNotice(
        region({ translationFailureReason: "refused" }),
        "ocr",
        "COMPLETED",
      ),
    ).toBeNull();
  });

  it("does not repeat an older attempt's reason when the job itself failed", () => {
    // A failed job never reached the callback that writes the reason.
    expect(
      redoOutcomeNotice(
        region({ translationFailureReason: "refused" }),
        "translation",
        "FAILED",
      ),
    ).toBeNull();
  });
});
