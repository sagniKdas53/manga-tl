import { describe, expect, it } from "vitest";
import type { LayerElement, OcrRegion } from "../../types";
import { regionIssue } from "../../utils/regionIssues";
import { regionRowStatus } from "../../utils/regionReview";

/**
 * A model declining a region must not read as the app or the provider breaking.
 *
 * Three different kinds of nothing come back from a translation attempt, and they all used to
 * surface as one "Translation failed": a refusal (pick another model, or write it yourself), an
 * unreadable source (re-OCR), and no answer at all (just try again). They need different things
 * from the user, so they have to say different things to the user.
 *
 * The wording is also load-bearing: a refusal is one model's decision about one attempt, not a
 * finding about the page. Another model usually translates the same page without comment.
 */

const region = (over: Partial<OcrRegion> = {}): OcrRegion =>
  ({
    id: "r1",
    text: "あいうえお",
    translatedText: null,
    detectedLanguage: "ja",
    confidence: 1,
    rotation: 0,
    bboxX: 0,
    bboxY: 0,
    bboxW: 10,
    bboxH: 10,
    panelReadingOrder: 1,
    bubbleReadingOrder: 1,
    translationFailed: true,
    ...over,
  }) as OcrRegion;

const element = (over: Partial<LayerElement> = {}): LayerElement =>
  ({
    id: "e1",
    regionId: "r1",
    text: "",
    visible: false,
    ...over,
  }) as LayerElement;

describe("a refused region explains itself as the model's decision", () => {
  it("names the model as the one that declined", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "refused" }),
      element(),
      false,
    );
    expect(issue?.title).toBe("Model declined this region");
    expect(issue?.kind).toBe("declined");
    expect(issue?.explanation).toContain(
      "not a fault in the app or the provider",
    );
  });

  it("says a refusal is not a verdict on the page", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "refused" }),
      element(),
      false,
    );
    // The user's own framing, and the point of the whole change: a refusal is often the model
    // overstepping, so the text must not imply the artwork was the problem.
    expect(issue?.explanation).toContain("another model often translates");
  });

  it("quotes the model's stated reason when it gave one", () => {
    const issue = regionIssue(
      region({
        translationFailureReason: "refused",
        translationRefusalDetail: "it looked explicit to me",
      }),
      element(),
      false,
    );
    // Its own field, rendered quoted as the model's claim: never part of the app's explanation.
    expect(issue?.statedReason).toBe("it looked explicit to me");
    expect(issue?.explanation).not.toContain("it looked explicit to me");
  });

  it("says nothing about a reason when the model gave none", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "refused" }),
      element(),
      false,
    );
    expect(issue?.statedReason).toBe("");
    expect(issue?.explanation).not.toContain("undefined");
  });
});

describe("the other two kinds of nothing say what to do instead", () => {
  it("sends an unreadable source to re-OCR, not to another model", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "unreadable" }),
      element(),
      false,
    );
    expect(issue?.title).toBe("Source unreadable");
    expect(issue?.kind).toBe("unreadable");
    expect(issue?.explanation).toContain("Redo OCR");
    // Leads with the fixes for the source, not with another model.
    expect(issue?.actions.slice(0, 2)).toEqual(["redo-ocr", "edit-source"]);
    expect(issue?.actions).not.toContain("try-another-model");
  });

  it("tells the user an unavailable provider usually clears", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "unavailable" }),
      element(),
      false,
    );
    expect(issue?.title).toBe("No answer from the provider");
    expect(issue?.explanation).toContain("try again");
  });

  it("falls back to the old wording when no reason was recorded", () => {
    // Every region that failed before this column existed, and every one whose worker predates
    // it. It must still get an explanation rather than an empty panel.
    const issue = regionIssue(region(), element(), false);
    expect(issue?.title).toBe("Translation failed");
    expect(issue?.explanation).toContain("nothing usable");
  });
});

describe("the Translation row distinguishes a refusal at a glance", () => {
  it('labels a refused region "Declined"', () => {
    expect(
      regionRowStatus(
        region({ translationFailureReason: "refused" }),
        element(),
      ),
    ).toEqual({ label: "Declined", tone: "warning" });
  });

  it('leaves every other failure as "Failed"', () => {
    for (const reason of ["unreadable", "unavailable", undefined] as const) {
      expect(
        regionRowStatus(
          region({ translationFailureReason: reason }),
          element(),
        ),
      ).toEqual({ label: "Failed", tone: "warning" });
    }
  });

  it("says nothing when the element is drawn", () => {
    expect(
      regionRowStatus(
        region({ translationFailureReason: "refused" }),
        element({ visible: true, text: "Something" }),
      ),
    ).toBeNull();
  });
});

describe("declined and blocked regions get their own kinds and actions", () => {
  it("puts both retries beside a decline, with the manual fixes and delete last", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "refused" }),
      undefined,
      false,
    );
    expect(issue?.actions.slice(0, 2)).toEqual([
      "redo-translation",
      "try-another-model",
    ]);
    for (const action of ["edit", "edit-source", "redo-ocr", "reject"])
      expect(issue?.actions).toContain(action);
    expect(issue?.actions.at(-1)).toBe("delete");
  });

  it("names a provider block as one, and leads with typing the translation", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "provider_blocked" }),
      undefined,
      false,
    );
    expect(issue?.kind).toBe("blocked");
    expect(issue?.title).toBe("Provider blocked this request");
    expect(issue?.actions[0]).toBe("edit");
    expect(issue?.statedReason).toBeUndefined();
  });

  it("says nothing was sent when no other model could be tried", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "no_alternate" }),
      undefined,
      false,
    );
    expect(issue?.title).toBe("No other model to try");
    expect(issue?.explanation).toContain("nothing was sent");
  });

  it("tells a lost reply apart from no answer, and says it was not re-sent", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "delivery_uncertain" }),
      undefined,
      false,
    );
    expect(issue?.kind).toBe("failed");
    expect(issue?.title).toBe("Reply lost; the call may have been charged");
    expect(issue?.explanation).toContain("not charged twice");
  });
});
