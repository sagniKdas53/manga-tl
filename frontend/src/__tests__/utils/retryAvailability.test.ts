import { describe, expect, it } from "vitest";
import {
  alternateAvailability,
  pendingRedoLabel,
} from "../../utils/retryAvailability";

/**
 * "Try another model" is offered exactly when the worker would ask someone (refusal plan §4,
 * worker `eligible_alternate`): fallbacks on, and a refusal alternate other than the primary.
 */
describe("alternateAvailability", () => {
  const base = {
    useFallbackModels: true,
    refusalModels: ["primary", "alt-a", "alt-b"],
    primaryModel: "primary",
  };

  it("picks the first alternate that is not the primary", () => {
    expect(alternateAvailability(base)).toEqual({
      available: true,
      block: null,
      reason: null,
      model: "alt-a",
    });
  });

  it("tells fallbacks off, no distinct model and a provider block apart", () => {
    expect(
      alternateAvailability({ ...base, useFallbackModels: false }).block,
    ).toBe("fallbacks-off");
    expect(alternateAvailability({ ...base, refusalModels: [] }).block).toBe(
      "no-alternate",
    );
    expect(
      alternateAvailability({ ...base, refusalModels: ["primary", " "] }).block,
    ).toBe("no-alternate");
    expect(
      alternateAvailability({
        ...base,
        region: { translationFailureReason: "provider_blocked" },
      }).block,
    ).toBe("provider-blocked");
  });

  it("gives every block its own sentence", () => {
    const reasons = new Set(
      [
        alternateAvailability({ ...base, useFallbackModels: false }),
        alternateAvailability({ ...base, refusalModels: null }),
        alternateAvailability({
          ...base,
          region: { translationFailureReason: "provider_blocked" },
        }),
      ].map((a) => a.reason),
    );
    expect(reasons.size).toBe(3);
  });

  it("treats a missing primary as no primary, not as a match", () => {
    expect(
      alternateAvailability({ ...base, primaryModel: undefined }).model,
    ).toBe("primary");
  });
});

describe("pendingRedoLabel", () => {
  it("names the operation", () => {
    expect(pendingRedoLabel({ type: "ocr", options: {} })).toBe("Redoing OCR");
    expect(pendingRedoLabel({ type: "translation", options: {} })).toBe(
      "Redoing translation",
    );
    expect(
      pendingRedoLabel({
        type: "translation",
        options: { bareContext: true, startAtFallback: true },
      }),
    ).toBe("Redoing translation with another model, without context");
  });
});
