import { isLayerShown } from "./layerTree";
import type { Layer, LayerElement, OcrRegion } from "../types";
import type { TextCollision } from "./textCollisions";
import type { TooSmall } from "./textLegibility";

/** A quick resolution the issues view offers. */
export type IssueAction =
  | "mask"
  | "reject"
  | "accept"
  | "delete"
  | "redo-translation"
  | "try-another-model"
  | "redo-ocr"
  | "edit"
  | "edit-source"
  | "fit"
  | "merge"
  | "keep";

export type IssueKind =
  | "cleanup"
  | "qa"
  | "declined"
  | "blocked"
  | "unreadable"
  | "failed"
  | "untranslated"
  | "overflow"
  | "too-small"
  | "overlap";

export interface RegionIssue {
  region: OcrRegion;
  /** The translation element that draws the region, when there is one. */
  element: LayerElement | undefined;
  kind: IssueKind;
  /** One line: what is wrong. */
  title: string;
  /** What it means for the page and what the actions do, in plain words. */
  explanation: string;
  /** The raw detector/QA text behind the finding, shown collapsed. */
  details: string | null;
  /** A suggestion that is not an action here, e.g. merging a fragment. */
  hint: string | null;
  /**
   * For a declined region: the model's own stated reason, shown quoted as the model's claim and
   * never as a translation. Empty when the model gave none. Undefined for every other kind.
   */
  statedReason?: string;
  actions: IssueAction[];
  /** For "merge": the region in the same balloon to merge this one with. */
  mergeWith?: OcrRegion;
}

export const ISSUE_ACTION_LABELS: Record<IssueAction, string> = {
  mask: "Cover with plain mask",
  reject: "Keep original",
  accept: "Keep translation",
  delete: "Delete region",
  "redo-translation": "Redo translation",
  "try-another-model": "Try another model",
  "redo-ocr": "Redo OCR",
  edit: "Type translation",
  "edit-source": "Type source text",
  fit: "Shrink to fit",
  merge: "Merge with its balloon",
  keep: "Keep as is",
};

/** An action's button label; "merge" names the region it merges with, by its Reader number. */
export function issueActionLabel(
  issue: RegionIssue,
  action: IssueAction,
): string {
  if (action === "merge" && issue.mergeWith?.bubbleReadingOrder != null)
    return `Merge with #${issue.mergeWith.bubbleReadingOrder}`;
  return ISSUE_ACTION_LABELS[action];
}

// QA says this when a bubble was split into pieces: "Fragment 「ほまみむ」 … this bubble is a
// single sentence". Merging the pieces is the fix, so the issue says so.
const FRAGMENT_FEEDBACK =
  /fragment|single sentence|part of (a|the|one) (longer )?sentence/i;

// No "mask" here: the scene only draws a region's cleanup under an element with text, so a plate
// on an untranslated region would never reach the render.
const NO_TEXT_ACTIONS: IssueAction[] = [
  "redo-translation",
  "edit",
  "redo-ocr",
  "edit-source",
  "reject",
  "delete",
];

// Refusal plan §7: on a declined region the two retries sit beside the explanation, with the
// manual fixes still there for a region that has no translation element. Delete stays last, as
// the one destructive action and not another way to dismiss the warning.
const DECLINED_ACTIONS: IssueAction[] = [
  "redo-translation",
  "try-another-model",
  "edit",
  "edit-source",
  "redo-ocr",
  "reject",
  "delete",
];

// A block stops the request on that provider, so typing the translation leads. The retries stay
// listed; "Try another model" is shown disabled with the reason (utils/retryAvailability.ts).
const BLOCKED_ACTIONS: IssueAction[] = [
  "edit",
  "redo-translation",
  "try-another-model",
  "edit-source",
  "redo-ocr",
  "reject",
  "delete",
];

// Another model will usually not read what this one could not: fix the source first.
const UNREADABLE_ACTIONS: IssueAction[] = [
  "redo-ocr",
  "edit-source",
  "edit",
  "redo-translation",
  "reject",
  "delete",
];

/**
 * What, if anything, needs a person on this region. `null` means nothing does: rejected and SFX
 * regions are settled decisions, shown in the layer list but never counted as work.
 */
export function regionIssue(
  region: OcrRegion,
  element: LayerElement | undefined,
  overflowing: boolean,
  collision?: TextCollision,
  tooSmall?: TooSmall,
): RegionIssue | null {
  const base = { region, element, details: null, hint: null };
  switch (region.qaStatus) {
    case "rejected":
    case "reject_sfx":
      return null;
    case "cleanup_review":
      return {
        ...base,
        kind: "cleanup",
        title: "No lettering found here",
        explanation:
          "The text detector found nothing to erase in this box, so the translation is drawn over the original. Cover it with a plain mask, keep the original, or delete the box if it isn't text.",
        details: region.qaFeedback || null,
        actions: ["mask", "reject", "edit", "delete"],
      };
    case "manual_review":
    case "failed":
      return {
        ...base,
        kind: "qa",
        title: "QA flagged this translation",
        explanation:
          region.qaFeedback || "QA asked for a person to check this region.",
        hint:
          region.qaFeedback && FRAGMENT_FEEDBACK.test(region.qaFeedback)
            ? "This reads like one piece of a longer sentence. Use Merge regions to join it with its neighbours; the block is then cleaned and translated as one."
            : null,
        actions: [
          "redo-translation",
          "edit",
          "accept",
          "mask",
          "redo-ocr",
          "edit-source",
          "delete",
        ],
      };
  }
  if (region.translationFailed) {
    // Say which kind of nothing came back. All three leave the original showing and look
    // identical, but they need different things from the user: a refusal needs a different
    // model, an unreadable source needs re-OCR, and an unavailable provider just needs another
    // go. Leaving them all as "Translation failed" is what makes a model's refusal look like
    // the app being broken.
    const reason = region.translationFailureReason;
    if (reason === "refused") {
      return {
        ...base,
        kind: "declined",
        title: "Model declined this region",
        explanation:
          "A model refused to translate this region, so the original is left showing. This is " +
          "the model's own decision, not a fault in the app or the provider, and not a verdict " +
          "on the artwork: another model often translates the same line without comment. Redo " +
          "it, try another model, or translate it yourself.",
        statedReason: (region.translationRefusalDetail || "").trim(),
        actions: DECLINED_ACTIONS,
      };
    }
    if (reason === "provider_blocked") {
      return {
        ...base,
        kind: "blocked",
        title: "Provider blocked this request",
        explanation:
          "The provider's own filter stopped the request before any model answered, so the " +
          "original is left showing and nothing else on that provider is asked for it. Type " +
          "the translation, or keep the original.",
        actions: BLOCKED_ACTIONS,
      };
    }
    if (reason === "unreadable") {
      return {
        ...base,
        kind: "unreadable",
        title: "Source unreadable",
        explanation:
          "The model read the region and reported it could not make out the text, so the " +
          "original is left showing. Another model will usually say the same of the same " +
          "characters: Redo OCR, or fix the source text by hand.",
        actions: UNREADABLE_ACTIONS,
      };
    }
    if (reason === "no_alternate") {
      return {
        ...base,
        kind: "failed",
        title: "No other model to try",
        explanation:
          "Another model was asked for, but none is eligible (Use Fallback Models is off, or no " +
          "distinct fallback model is configured), so nothing was sent. Redo it on the " +
          "chapter's model, add a fallback in Settings, or translate it yourself.",
        actions: NO_TEXT_ACTIONS,
      };
    }
    if (reason === "delivery_uncertain") {
      return {
        ...base,
        kind: "failed",
        title: "Reply lost; the call may have been charged",
        explanation:
          "The request reached the provider but its reply never arrived (a timeout or a dropped " +
          "connection), so the original is left showing. It was not sent again on its own, so " +
          "you are not charged twice. Redo it when you're ready, or translate it yourself.",
        actions: NO_TEXT_ACTIONS,
      };
    }
    if (reason === "unavailable") {
      return {
        ...base,
        kind: "failed",
        title: "No answer from the provider",
        explanation:
          "Nothing came back at all — a timeout, a rate limit or a provider error — so the " +
          "original is left showing. This usually clears on its own; try again.",
        actions: NO_TEXT_ACTIONS,
      };
    }
    return {
      ...base,
      kind: "failed",
      title: "Translation failed",
      explanation:
        "The translator returned nothing usable for this region, so the original is left showing.",
      actions: NO_TEXT_ACTIONS,
    };
  }
  if (!(element?.text || "").trim()) {
    return {
      ...base,
      kind: "untranslated",
      title: "Not translated",
      explanation:
        "OCR read this region but it has no translation, so the original is left showing.",
      actions: NO_TEXT_ACTIONS,
    };
  }
  // The layout findings below are judged on the page, never stored. "Keep as is" settles them
  // (`layout_accepted`) until the text changes: a translation redo that produces text clears it,
  // as do a QA run and an editor save that changes how the text is laid out.
  if (region.qaStatus === "layout_accepted") return null;
  if (overflowing) {
    return {
      ...base,
      kind: "overflow",
      title: "Text doesn't fit its box",
      explanation: element?.autoSize
        ? "The translation is taller than its box even at the smallest size (the red dotted outline). Make the box bigger or the text shorter."
        : "The translation is taller than its box (the red dotted outline). Shrink it to fit, or make the box bigger or the text shorter.",
      actions: element?.autoSize
        ? ["edit", "mask", "keep"]
        : ["fit", "edit", "mask", "keep"],
    };
  }
  if (tooSmall) {
    // Before the overlap: a squeezed column is usually what runs into its balloon-mate too, and
    // merging fixes both.
    const mate = tooSmall.mergeWith;
    return {
      ...base,
      kind: "too-small",
      title: "Text too small to read",
      explanation: mate
        ? `This translation fits its box only at ${Math.round(tooSmall.fontSize)} px, far smaller than the text it replaces. Its box is a narrow column of a balloon it shares with #${mate.bubbleReadingOrder ?? "?"}, which already fills the balloon, so the box cannot grow. Merge the two: the balloon is then translated and set as one block at a readable size.`
        : `This translation fits its box only at ${Math.round(tooSmall.fontSize)} px, far smaller than the text it replaces. Make the box bigger or the text shorter, or keep it as it is.`,
      mergeWith: mate,
      actions: mate ? ["merge", "edit", "keep"] : ["edit", "keep"],
    };
  }
  if (collision) {
    // Last: fixing an overflow often clears the overlap too. Only the side that should change
    // carries it (textCollisions `sidesToChange`, the backend shrink's rule), so a pair is one issue.
    const other =
      collision.other?.bubbleReadingOrder != null
        ? `bubble ${collision.other.bubbleReadingOrder}`
        : "another text box";
    return {
      ...base,
      kind: "overlap",
      title: "Text runs into another box",
      explanation: collision.turned
        ? `This translation's text overlaps ${other}'s. One of them is drawn at an angle, and the automatic shrink never cuts angled text. Make this box smaller or move it, or shorten the text.`
        : `This translation's text overlaps ${other}'s. The automatic shrink only cuts a box back when enough room and a readable size are left, so this one is yours. Make this box smaller or move it, or shorten the text.`,
      actions: ["edit", "mask", "keep"],
    };
  }
  return null;
}

/** Every region needing a person, in reading order. */
export function regionIssues(
  regions: OcrRegion[],
  elementByRegion: Map<string, LayerElement>,
  overflowingElementIds: Set<string>,
  collisions: Map<string, TextCollision> = new Map(),
  tooSmall: Map<string, TooSmall> = new Map(),
): RegionIssue[] {
  return regions
    .map((region) => {
      const element = elementByRegion.get(region.id);
      return regionIssue(
        region,
        element,
        !!element &&
          element.visible === true &&
          overflowingElementIds.has(element.id),
        collisions.get(region.id),
        tooSmall.get(region.id),
      );
    })
    .filter((issue): issue is RegionIssue => issue !== null)
    .sort(
      (a, b) =>
        (a.region.bubbleReadingOrder ?? Number.MAX_SAFE_INTEGER) -
        (b.region.bubbleReadingOrder ?? Number.MAX_SAFE_INTEGER),
    );
}

/**
 * The element that draws each region on the page: from the topmost visible translation layer that
 * has one, preferring a visible element. Region-redo overlays sit on top, so a redone bubble
 * resolves to its newest reading.
 */
export function translationElementByRegion(
  layers: { layer: Layer; elements: LayerElement[] }[],
): Map<string, LayerElement> {
  const byRegion = new Map<string, LayerElement>();
  const translationLayers = layers
    .filter(
      (l) => l.layer.type === "translation" && isLayerShown(l.layer, layers),
    )
    .sort((a, b) => b.layer.zOrder - a.layer.zOrder);
  for (const { elements } of translationLayers) {
    for (const element of elements) {
      if (!element.regionId) continue;
      const seen = byRegion.get(element.regionId);
      if (!seen || (seen.visible !== true && element.visible === true)) {
        byRegion.set(element.regionId, element);
      }
    }
  }
  return byRegion;
}
