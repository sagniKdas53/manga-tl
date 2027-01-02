import { describe, expect, it } from "vitest";
import { withFreshCover } from "../../utils/coverRefresh";

describe("withFreshCover", () => {
  const prev = { id: "c1", title: "Edited here", renderedCoverUrl: null };

  it("takes the new translated cover and nothing else", () => {
    const next = withFreshCover(prev, {
      id: "c1",
      renderedCoverUrl: "/api/pages/p1/rendered/thumbnail?revision=2",
    });
    expect(next).toEqual({
      id: "c1",
      title: "Edited here",
      renderedCoverUrl: "/api/pages/p1/rendered/thumbnail?revision=2",
    });
  });

  it("keeps the same object when the cover is unchanged", () => {
    expect(withFreshCover(prev, { id: "c1" })).toBe(prev);
  });

  it("ignores a record for another series or chapter", () => {
    expect(withFreshCover(prev, { id: "c2", renderedCoverUrl: "/x" })).toBe(
      prev,
    );
    expect(withFreshCover(null, { id: "c1", renderedCoverUrl: "/x" })).toBe(
      null,
    );
  });

  it("drops a superseded cover when the fresh record has none", () => {
    expect(
      withFreshCover({ ...prev, renderedCoverUrl: "/old" }, { id: "c1" })
        ?.renderedCoverUrl,
    ).toBeNull();
  });
});
