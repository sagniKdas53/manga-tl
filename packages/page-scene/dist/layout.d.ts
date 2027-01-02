export interface FitResult {
    fontSize: number;
    lines: string[];
    overflow: boolean;
    lineCenters?: number[];
}
export interface TextBoxInset {
    paddingPx: number;
    safetyPercent: number;
}
export declare const DEFAULT_TEXT_BOX_INSET: TextBoxInset;
/**
 * System Settings' text-box geometry: padding as a percentage of each box's shorter side, raised
 * to a min px (never more than a quarter of that side) and capped at a max px (0 turns padding
 * off; the max wins over the min), then the share of the rest text may use. The backend
 * resolves the same rule per box for the renderer (`TextBoxGeometry::padding_px`); the editor
 * resolves it here, so both fit text into the same rectangle.
 */
export interface TextBoxGeometry {
    paddingPercent: number;
    paddingMinPx: number;
    paddingMaxPx: number;
    safetyPercent: number;
}
/** Reproduces the pre-settings export: 4 px on any box at least 100 px across, no shrink. */
export declare const DEFAULT_TEXT_BOX_GEOMETRY: TextBoxGeometry;
/** The inset for one box under `geometry`. */
export declare function insetForBox(box: {
    width: number;
    height: number;
}, geometry?: TextBoxGeometry): TextBoxInset;
export interface FitBox {
    x: number;
    y: number;
    width: number;
    height: number;
}
export interface FitTextInput {
    text: string;
    maxWidth: number;
    maxHeight: number;
    fontFamily: string;
    defaultFontSize?: number;
    shape?: "rectangular" | "elliptical";
    boxX?: number;
    boxY?: number;
    maskPolygon?: string | null;
    fontWeight?: string;
    fontStyle?: string;
    /**
     * A size whose words fit no line count inside the outline is wrapped to the plain box. With this
     * set, such a size isn't a clean fit, so a smaller one that keeps to the outline wins. Set for
     * turned text only (#180): level text keeps the old rule, which many placed texts depend on.
     */
    keepToOutline?: boolean;
}
export type TextMeasurer = (font: string, text: string) => number;
export declare function textFitBox(box: FitBox, inset?: TextBoxInset): FitBox;
export declare function clampLineCenter(center: number, lineWidth: number, boxX: number, boxWidth: number): number;
/**
 * E3 (#180): a balloon outline, given in page pixels, in the level frame of a text box drawn turned
 * by `rotationDegrees` about the box's centre. Text is fitted level and then turned, so the outline
 * it is narrowed to has to be turned back first; otherwise a tilted balloon's spans land on the
 * wrong lines. A level box gets its outline back unchanged.
 *
 * A level rectangle on a turned box is the box the text was detected in, not a balloon. Turned back
 * it would only cut the corners off the text box, so it comes back empty: no outline.
 */
export declare function outlineInTextFrame(outline: [number, number][], box: FitBox, rotationDegrees: number): [number, number][];
export declare function fitTextInBox({ text, maxWidth, maxHeight, fontFamily, defaultFontSize, shape, boxX, boxY, maskPolygon, fontWeight, fontStyle, keepToOutline, }: FitTextInput, measureText: TextMeasurer): FitResult;
