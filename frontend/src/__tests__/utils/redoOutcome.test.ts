import { describe, expect, it } from "vitest";
import type { OcrRegion } from "../../types";
import {
  redoJobSettled,
  redoOutcomeNotice,
  redoReceiptSettled,
} from "../../utils/redoOutcome";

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

describe("redoJobSettled", () => {
  // A job_update carries the backend's Job row; a region redo's payload names its region.
  const update = (over: Record<string, unknown> = {}) => ({
    type: "region-redo-tl",
    status: "COMPLETED",
    imageId: "img1",
    payload: JSON.stringify({ regionId: "r1", redoType: "translation" }),
    ...over,
  });

  it("settles on this region's redo of this kind", () => {
    expect(redoJobSettled(update(), "r1", "translation", "img1")).toBe(
      "COMPLETED",
    );
    expect(
      redoJobSettled(update({ status: "FAILED" }), "r1", "translation", "img1"),
    ).toBe("FAILED");
  });

  it("waits while the job is still running", () => {
    expect(
      redoJobSettled(
        update({ status: "PROCESSING" }),
        "r1",
        "translation",
        "img1",
      ),
    ).toBeNull();
  });

  it("ignores the other kind of redo on the same region", () => {
    // The overlap the sidebar allows: an OCR redo finishing must not end the translation redo's
    // wait, or its spinner stops and its listener goes before its own result arrives.
    const ocrDone = update({
      type: "region-redo-ocr",
      payload: JSON.stringify({ regionId: "r1", redoType: "ocr" }),
    });
    expect(redoJobSettled(ocrDone, "r1", "translation", "img1")).toBeNull();
    expect(redoJobSettled(update(), "r1", "ocr", "img1")).toBe(null);
  });

  it("ignores a redo of another region on the same page", () => {
    const other = update({ payload: JSON.stringify({ regionId: "r2" }) });
    expect(redoJobSettled(other, "r1", "translation", "img1")).toBeNull();
  });

  it("ignores another image, a page job, and a payload it cannot read", () => {
    expect(
      redoJobSettled(update({ imageId: "img2" }), "r1", "translation", "img1"),
    ).toBeNull();
    expect(
      redoJobSettled(
        update({ type: "translation" }),
        "r1",
        "translation",
        "img1",
      ),
    ).toBeNull();
    for (const payload of [undefined, null, "", "{not json"]) {
      expect(
        redoJobSettled(update({ payload }), "r1", "translation", "img1"),
      ).toBeNull();
    }
  });
});

describe("redoReceiptSettled", () => {
  it("matches the redo's own job ID and nothing else", () => {
    expect(redoReceiptSettled({ id: "j1", status: "COMPLETED" }, "j1")).toBe(
      "COMPLETED",
    );
    // A same-kind redo of the same region, from another tab, is another job.
    expect(
      redoReceiptSettled({ id: "j2", status: "COMPLETED" }, "j1"),
    ).toBeNull();
  });

  it("waits through non-terminal statuses", () => {
    expect(
      redoReceiptSettled({ id: "j1", status: "PENDING" }, "j1"),
    ).toBeNull();
    expect(
      redoReceiptSettled({ id: "j1", status: "RUNNING" }, "j1"),
    ).toBeNull();
    expect(redoReceiptSettled({ id: "j1", status: "FAILED" }, "j1")).toBe(
      "FAILED",
    );
  });
});

describe("the notices for a redo that could not ask anyone", () => {
  it("names a provider block", () => {
    const notice = redoOutcomeNotice(
      region({ translationFailureReason: "provider_blocked" }),
      "translation",
    );
    expect(notice?.title).toBe("The provider blocked this request");
    expect(notice?.message).toContain("The previous translation is kept.");
  });

  it("says nothing was sent when no other model was eligible", () => {
    const notice = redoOutcomeNotice(
      region({ translationFailureReason: "no_alternate" }),
      "translation",
    );
    expect(notice?.title).toBe("No other model to try");
    expect(notice?.message).toContain("Nothing was sent.");
  });

  it("says a lost reply may have been charged and was not re-sent", () => {
    const notice = redoOutcomeNotice(
      region({ translationFailureReason: "delivery_uncertain" }),
      "translation",
    );
    expect(notice?.title).toBe("The reply was lost");
    expect(notice?.message).toContain("may have been charged");
    expect(notice?.message).toContain("not sent again on its own");
  });
});
