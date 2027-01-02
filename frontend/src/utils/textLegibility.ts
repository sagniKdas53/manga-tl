import type { LayerElement, OcrRegion } from "../types";

/**
 * Text set too small to read: the layout found room for it, but only at a size nobody can read.
 *
 * The usual cause is a balloon whose last vertical column OCR split off as its own region. The
 * column's box is a few tens of pixels wide, the balloon's other region already fills the
 * balloon, so the box cannot grow (the backend's F5 rule), and the English is fitted at the floor
 * of the size search. Merging the column into its balloon-mate translates and sets the balloon as
 * one block, which is the fix.
 */
export interface TooSmall {
  /** The size the text is set at, in page pixels. */
  fontSize: number;
  /** About how big one source character is, in page pixels. */
  sourceSize: number;
  /** Another region in the same balloon to merge with, the nearest one. */
  mergeWith?: OcrRegion;
}

/** At or under this, the text is at the size search's floor (6 px): too small whatever the page. */
const FLOOR_PX = 7;
/** Above this the text is readable on any page, however much smaller than its source it is. */
const READABLE_PX = 14;
/** Smaller than this share of the source's character size means the box squeezed it. */
const SQUEEZED_RATIO = 0.35;

const SETTLED = new Set(["rejected", "reject_sfx"]);
const isLettering = (region: OcrRegion) =>
  /^(sfx|sign)$/i.test(region.regionType || "");

/**
 * About how big one source character is: the box's area shared out between its characters. Only
 * the count of characters is used, never the text.
 */
export function sourceCharSize(region: OcrRegion): number | null {
  const chars = [...(region.text || "").replace(/\s+/g, "")].length;
  if (chars < 2 || region.bboxW <= 0 || region.bboxH <= 0) return null;
  return Math.sqrt((region.bboxW * region.bboxH) / chars);
}

/** Whether text set at `fontSize` for this region is too small to read. */
export function isTooSmall(fontSize: number, region: OcrRegion): boolean {
  if (fontSize <= FLOOR_PX) return true;
  if (fontSize >= READABLE_PX) return false;
  const source = sourceCharSize(region);
  return source !== null && fontSize < SQUEEZED_RATIO * source;
}

const centre = (r: OcrRegion) => [r.bboxX + r.bboxW / 2, r.bboxY + r.bboxH / 2];

/** The nearest other dialogue region in the same balloon: what a merge would join. */
export function balloonMate(
  region: OcrRegion,
  regions: OcrRegion[],
): OcrRegion | undefined {
  if (!region.bubbleId) return undefined;
  const [x, y] = centre(region);
  let best: OcrRegion | undefined;
  let bestDistance = Infinity;
  for (const other of regions) {
    if (
      other.id === region.id ||
      other.bubbleId !== region.bubbleId ||
      SETTLED.has(other.qaStatus || "") ||
      isLettering(other)
    )
      continue;
    const [ox, oy] = centre(other);
    const distance = Math.hypot(ox - x, oy - y);
    if (distance < bestDistance) {
      best = other;
      bestDistance = distance;
    }
  }
  return best;
}

/**
 * Every region whose drawn text is too small to read, with the balloon-mate to merge it into.
 *
 * @param fontSizeOf the size an element is drawn at (the canvas's own fit, `elementFit`)
 */
export function tooSmallRegions(
  regions: OcrRegion[],
  elementByRegion: Map<string, LayerElement>,
  fontSizeOf: (element: LayerElement) => number,
): Map<string, TooSmall> {
  const found = new Map<string, TooSmall>();
  for (const region of regions) {
    const element = elementByRegion.get(region.id);
    if (!element || element.visible !== true || !(element.text || "").trim())
      continue;
    const fontSize = fontSizeOf(element);
    if (!isTooSmall(fontSize, region)) continue;
    found.set(region.id, {
      fontSize,
      sourceSize: sourceCharSize(region) ?? 0,
      mergeWith: balloonMate(region, regions),
    });
  }
  return found;
}
