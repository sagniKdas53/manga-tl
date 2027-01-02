import { describe, expect, it } from "vitest";
import {
  balloonMate,
  isTooSmall,
  sourceCharSize,
  tooSmallRegions,
} from "../../utils/textLegibility";
import {
  issueActionLabel,
  regionIssue,
  regionIssues,
} from "../../utils/regionIssues";
import type { LayerElement, OcrRegion } from "../../types";

// Geometry only: the text is filler of the right length (no page text in the repo).
const region = (id: string, order: number, extra: Partial<OcrRegion> = {}) =>
  ({
    id,
    text: "あいうえおかきくけこさしすせ", // 14 characters
    bubbleReadingOrder: order,
    bboxX: 0,
    bboxY: 0,
    bboxW: 120,
    bboxH: 300,
    qaStatus: "passed",
    ...extra,
  }) as unknown as OcrRegion;

const element = (regionId: string, extra: Partial<LayerElement> = {}) =>
  ({
    id: `e-${regionId}`,
    regionId,
    text: "Some English",
    visible: true,
    x: 0,
    y: 0,
    maxWidth: 100,
    maxHeight: 100,
    ...extra,
  }) as unknown as LayerElement;

// A narrow column split off a balloon: 31 x 386 px, as on the page that showed this.
const column = region("col", 9, {
  bboxX: 1331,
  bboxY: 1019,
  bboxW: 31,
  bboxH: 386,
  bubbleId: "b1",
});
const mate = region("main", 5, {
  bboxX: 1200,
  bboxY: 1000,
  bboxW: 120,
  bboxH: 400,
  bubbleId: "b1",
});

describe("text too small to read", () => {
  it("measures the source by its box and character count, never its words", () => {
    expect(sourceCharSize(column)).toBeCloseTo(Math.sqrt((31 * 386) / 14));
    expect(sourceCharSize(region("x", 1, { text: "あ" }))).toBeNull();
  });

  it("flags text at the size floor, and text squeezed far below its source", () => {
    expect(isTooSmall(6, mate)).toBe(true);
    // Source characters about 30 px: 9 px English is a third of that.
    expect(isTooSmall(9, column)).toBe(true);
    // Readable on any page, however much smaller than a large shout.
    expect(isTooSmall(14, region("shout", 1, { bboxW: 600, bboxH: 600 }))).toBe(
      false,
    );
    // Small source, small English: a side note set as small as it was drawn.
    expect(
      isTooSmall(
        10,
        region("note", 1, {
          bboxW: 20,
          bboxH: 150,
          text: "あいうえおかきくけこ",
        }),
      ),
    ).toBe(false);
  });

  it("names the nearest dialogue region in the same balloon to merge with", () => {
    const sfx = region("sfx", 7, {
      bboxX: 1340,
      bboxY: 1100,
      bubbleId: "b1",
      regionType: "sfx",
    });
    const rejected = region("old", 8, {
      bboxX: 1335,
      bboxY: 1020,
      bubbleId: "b1",
      qaStatus: "rejected",
    });
    const elsewhere = region("far", 2, { bboxX: 1330, bboxY: 1015 });
    expect(
      balloonMate(column, [column, sfx, rejected, elsewhere, mate])?.id,
    ).toBe("main");
    expect(balloonMate(elsewhere, [column, elsewhere, mate])).toBeUndefined();
  });

  it("finds the squeezed column and raises Merge with #N, edit and Keep as is", () => {
    const found = tooSmallRegions(
      [column, mate],
      new Map([
        ["col", element("col")],
        ["main", element("main")],
      ]),
      (e) => (e.regionId === "col" ? 6 : 22),
    );
    expect([...found.keys()]).toEqual(["col"]);
    const issue = regionIssue(
      column,
      element("col"),
      false,
      undefined,
      found.get("col"),
    )!;
    expect(issue.kind).toBe("too-small");
    expect(issue.actions).toEqual(["merge", "edit", "keep"]);
    expect(issue.mergeWith?.id).toBe("main");
    expect(issueActionLabel(issue, "merge")).toBe("Merge with #5");
    expect(issue.explanation).toContain("#5");
  });

  it("is not raised for hidden or empty text", () => {
    const found = tooSmallRegions(
      [column],
      new Map([["col", element("col", { visible: false })]]),
      () => 6,
    );
    expect(found.size).toBe(0);
  });

  it("comes after an overflow and before an overlap", () => {
    const tiny = { fontSize: 6, sourceSize: 30 };
    const collision = { other: mate, turned: false };
    expect(
      regionIssue(column, element("col"), true, collision, tiny)?.kind,
    ).toBe("overflow");
    expect(
      regionIssue(column, element("col"), false, collision, tiny)?.kind,
    ).toBe("too-small");
  });
});

describe("Keep as is", () => {
  const collision = { other: mate, turned: false };

  it("is offered on every layout finding", () => {
    expect(regionIssue(column, element("col"), true)?.actions).toContain(
      "keep",
    );
    expect(
      regionIssue(column, element("col"), false, collision)?.actions,
    ).toEqual(["edit", "mask", "keep"]);
  });

  it("settles layout findings once kept, but never a QA or translation finding", () => {
    const kept = { ...column, qaStatus: "layout_accepted" as const };
    expect(
      regionIssue(kept, element("col"), true, collision, {
        fontSize: 6,
        sourceSize: 30,
      }),
    ).toBeNull();
    expect(
      regionIssues(
        [kept],
        new Map([["col", element("col")]]),
        new Set(["e-col"]),
      ),
    ).toEqual([]);
    expect(
      regionIssue({ ...kept, translationFailed: true }, element("col"), false)
        ?.kind,
    ).toBe("failed");
    expect(regionIssue(kept, element("col", { text: "" }), false)?.kind).toBe(
      "untranslated",
    );
  });
});
