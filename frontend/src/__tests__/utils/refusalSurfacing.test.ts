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
    expect(issue?.title).toBe("The model declined this region");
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
    expect(issue?.explanation).toContain("it looked explicit to me");
    expect(issue?.explanation).toContain("stated reason");
  });

  it("says nothing about a reason when the model gave none", () => {
    const issue = regionIssue(
      region({ translationFailureReason: "refused" }),
      element(),
      false,
    );
    expect(issue?.explanation).not.toContain("stated reason");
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
    expect(issue?.title).toBe("The model could not read the source");
    expect(issue?.explanation).toContain("Redo OCR");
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
