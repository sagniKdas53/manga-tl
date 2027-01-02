import {
  clampLineCenter,
  fitTextInBox,
  outlineInTextFrame,
  textFitBox,
  type FitBox,
  type TextMeasurer,
} from "./layout.js";
import { fontFamilyList, SYMBOL_FALLBACK_FAMILY } from "./fonts.js";

export interface SceneAsset {
  href: string;
  width: number;
  height: number;
}

export interface SceneTransform extends FitBox {
  rotationDegrees: number;
}

export interface SceneTextStyle {
  fontFamily: string;
  fill: string;
  stroke: string;
  weight: number;
  /** Inset in px on every side, resolved per box by the scene builder from System Settings. */
  padding: number;
  /**
   * Share (1–100) of the padded box text may use. Not in the frozen scene contract: the render
   * job carries the System Settings value and the worker attaches it here. Absent means 100.
   */
  safetyPercent?: number;
  /**
   * Contract rule 8 (2026-10-02): the user's fixed font px, present only when they turned
   * auto-size off. The lines still wrap as the editor wraps them; only the drawn size is fixed.
   */
  fontSize?: number;
  /** Contract rule 8: "italic" when the user chose it; absent means normal. */
  fontStyle?: "normal" | "italic";
  /** Contract rule 8: "elliptical" when the user chose that box shape; absent means rectangular. */
  shape?: "rectangular" | "elliptical";
  /**
   * Contract rule 9 (G2): the traced balloon outline, at least three [x, y] pairs in source px,
   * present only when the element has one. The fitter narrows the lines to it wherever it is at
   * least as wide as the text box, exactly as the editor's own fit does.
   */
  maskPolygon?: [number, number][];
}

export interface SceneTextObject {
  objectId: string;
  text: string;
  transform: SceneTransform;
  writingMode: "horizontal-tb" | "vertical-rl" | "vertical-lr";
  alignment: "start" | "center" | "end" | "justify";
  style: SceneTextStyle;
  visible: boolean;
  zIndex: number;
}

export interface SceneCleanupAsset extends SceneAsset {
  cleanupId: string;
  x: number;
  y: number;
  zIndex: number;
  visible: boolean;
  /** Contract rule 7 (tracker R7): the editor's patch opacity in [0, 1]; absent means 1. */
  opacity?: number;
}

/**
 * A cleanup patch fills its rect exactly, whatever the rect's aspect ratio. An edited patch may be
 * resized non-uniformly, and SVG's default (`xMidYMid meet`) would letterbox it instead. The editor
 * canvas draws its patches with the same value so the two agree pixel for pixel.
 */
export const CLEANUP_PRESERVE_ASPECT_RATIO = "none";

/** The opacity attribute a cleanup patch carries, or undefined when it is opaque. */
export function cleanupOpacity(
  opacity: number | undefined,
): number | undefined {
  if (opacity === undefined || !Number.isFinite(opacity) || opacity >= 1)
    return undefined;
  return Math.max(0, opacity);
}

export interface PageSceneContentInput {
  source: SceneAsset;
  cleanupAssets: SceneCleanupAsset[];
  textObjects: SceneTextObject[];
}

export interface ResolvedLineBox extends FitBox {
  text: string;
}

export interface ResolvedTextObject {
  objectId: string;
  fontSize: number;
  lineBoxes: ResolvedLineBox[];
}

/**
 * Stroke width as a fraction of the resolved font px (tracker R2, user decision 2 of 2026-09-17).
 * Read off Torii's client (`renderPipelineVectorText`, 2026-09-18): 6 px at 24 px, 8-12 px at
 * 40-77 px, i.e. 15-25 %. The previous 4 % was about five times too thin to read as a halo.
 */
export const STROKE_WIDTH_RATIO = 0.18;

/**
 * What the renderer hands back per text object: the font px it settled on, the line breaks, and each
 * line's box `[x, y, width, height]` in page px. The boxes are before the object's rotation (the
 * contract's `line_boxes` rect), one line height tall. The backend reads them to find text that
 * collides with another object's text (#182).
 */
export interface ResolvedTextLayout {
  object_id: string;
  font_size: number;
  lines: string[];
  line_boxes: [number, number, number, number][];
}

const tenth = (value: number) => Math.round(value * 10) / 10;

export function resolvedTextLayout(
  scene: ResolvedPageScene,
): ResolvedTextLayout[] {
  return scene.objects
    .filter((object) => object.lineBoxes.length > 0)
    .map((object) => ({
      object_id: object.objectId,
      font_size: object.fontSize,
      lines: object.lineBoxes.map((line) => line.text),
      line_boxes: object.lineBoxes.map(
        (line) =>
          [tenth(line.x), tenth(line.y), tenth(line.width), tenth(line.height)] as [
            number,
            number,
            number,
            number,
          ],
      ),
    }));
}

export interface SceneLayoutDiagnostic {
  code: "empty-manual-text" | "object-clips-page" | "text-overflow";
  objectId: string;
}

export interface ResolvedPageScene {
  input: PageSceneContentInput;
  objects: ResolvedTextObject[];
  diagnostics: SceneLayoutDiagnostic[];
}

function fontSpec(style: SceneTextStyle, fontSize: number) {
  const italic = style.fontStyle === "italic" ? "italic " : "";
  return `${style.weight} ${italic}${fontSize}px ${fontFamilyList(style.fontFamily)}`;
}

/** The user's fixed size when it is a usable number, else undefined (auto-fit). */
function fixedFontSize(style: SceneTextStyle): number | undefined {
  const size = style.fontSize;
  return typeof size === "number" && Number.isFinite(size) && size > 0
    ? size
    : undefined;
}

function unrotatedBounds(transform: SceneTransform): FitBox {
  const radians = (transform.rotationDegrees * Math.PI) / 180;
  const cosine = Math.abs(Math.cos(radians));
  const sine = Math.abs(Math.sin(radians));
  const width = transform.width * cosine + transform.height * sine;
  const height = transform.width * sine + transform.height * cosine;
  return {
    x: transform.x + (transform.width - width) / 2,
    y: transform.y + (transform.height - height) / 2,
    width,
    height,
  };
}

/**
 * Resolves line geometry from an immutable content input. It owns layout only: source pixels,
 * cleanup pixels, OCR evidence, and editor controls remain outside this pure scene boundary.
 */
export function resolvePageScene(
  input: PageSceneContentInput,
  measureText: TextMeasurer,
): ResolvedPageScene {
  const diagnostics: SceneLayoutDiagnostic[] = [];
  const objects: ResolvedTextObject[] = [];

  for (const object of [...input.textObjects].sort(
    (left, right) => left.zIndex - right.zIndex,
  )) {
    if (!object.visible) continue;
    if (!object.text) {
      diagnostics.push({
        code: "empty-manual-text",
        objectId: object.objectId,
      });
      objects.push({ objectId: object.objectId, fontSize: 0, lineBoxes: [] });
      continue;
    }

    const bounds = unrotatedBounds(object.transform);
    if (
      bounds.x < 0 ||
      bounds.y < 0 ||
      bounds.x + bounds.width > input.source.width ||
      bounds.y + bounds.height > input.source.height
    ) {
      diagnostics.push({
        code: "object-clips-page",
        objectId: object.objectId,
      });
    }

    const fitBox = textFitBox(object.transform, {
      paddingPx: object.style.padding,
      safetyPercent: object.style.safetyPercent ?? 100,
    });
    // The editor's own rule (frontend elementFit): wrap with the fitter, seeded with the user's
    // size; draw at that size when auto-size is off, at the fitted size otherwise.
    const fixedSize = fixedFontSize(object.style);
    const fit = fitTextInBox(
      {
        text: object.text,
        maxWidth: fitBox.width,
        maxHeight: fitBox.height,
        fontFamily: object.style.fontFamily,
        defaultFontSize: fixedSize ?? 16,
        shape: object.style.shape === "elliptical" ? "elliptical" : "rectangular",
        boxX: fitBox.x,
        boxY: fitBox.y,
        maskPolygon: object.style.maskPolygon
          ? JSON.stringify(
              outlineInTextFrame(
                object.style.maskPolygon,
                object.transform,
                object.transform.rotationDegrees,
              ),
            )
          : undefined,
        fontWeight: String(object.style.weight),
        fontStyle: object.style.fontStyle === "italic" ? "italic" : "normal",
        keepToOutline: Boolean(object.transform.rotationDegrees),
      },
      measureText,
    );
    const fontSize = fixedSize ?? fit.fontSize;
    const overflow =
      fixedSize === undefined
        ? fit.overflow
        : fit.lines.length * fixedSize * 1.2 > object.transform.height;
    if (overflow) {
      diagnostics.push({ code: "text-overflow", objectId: object.objectId });
    }

    const lineHeight = fontSize * 1.2;
    const startY =
      object.transform.y +
      object.transform.height / 2 -
      ((fit.lines.length - 1) * lineHeight) / 2;
    const lineBoxes = fit.lines.map((line, index) => {
      const width = measureText(fontSpec(object.style, fontSize), line);
      const center = clampLineCenter(
        fit.lineCenters?.at(index) ?? fitBox.x + fitBox.width / 2,
        width,
        fitBox.x,
        fitBox.width,
      );
      const x =
        object.alignment === "start"
          ? fitBox.x
          : object.alignment === "end"
            ? fitBox.x + fitBox.width - width
            : center - width / 2;
      return {
        x,
        y: startY + index * lineHeight - lineHeight / 2,
        width,
        height: lineHeight,
        text: line,
      };
    });
    objects.push({
      objectId: object.objectId,
      fontSize,
      lineBoxes,
    });
  }

  return { input, objects, diagnostics };
}

/**
 * Formats a scene number for an SVG attribute. The scene arrives from outside this package, so
 * a numeric field is coerced and refused unless it is a finite number; nothing but digits, a sign,
 * a point, or an exponent can reach the markup through it (CodeQL js/html-constructed-from-input).
 */
function svgNumber(value: number): string {
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) {
    throw new TypeError(
      `page-scene: expected a finite number, got ${String(value)}`,
    );
  }
  return String(numeric);
}

function escapeXml(value: string): string {
  return value.replace(
    /[&<>"']/g,
    (character) =>
      ({
        "&": "&amp;",
        "<": "&lt;",
        ">": "&gt;",
        '"': "&quot;",
        "'": "&apos;",
      })[character]!,
  );
}

/**
 * Produces a trusted SVG content scene. It contains source pixels, active cleanup assets, and
 * resolved glyphs only; the static renderer installs this markup into an SVG document directly.
 */
export function renderPageSceneSvg(scene: ResolvedPageScene): string {
  const { source } = scene.input;
  const resolvedById = new Map(
    scene.objects.map((object) => [object.objectId, object]),
  );
  const cleanupMarkup = [...scene.input.cleanupAssets]
    .filter((asset) => asset.visible)
    .sort((left, right) => left.zIndex - right.zIndex)
    .map((asset) => {
      const opacity = cleanupOpacity(asset.opacity);
      const opacityAttribute =
        opacity === undefined ? "" : ` opacity="${svgNumber(opacity)}"`;
      return `<image data-cleanup-id="${escapeXml(asset.cleanupId)}" href="${escapeXml(asset.href)}" x="${svgNumber(asset.x)}" y="${svgNumber(asset.y)}" width="${svgNumber(asset.width)}" height="${svgNumber(asset.height)}" preserveAspectRatio="${CLEANUP_PRESERVE_ASPECT_RATIO}"${opacityAttribute}/>`;
    })
    .join("");
  const glyphMarkup = [...scene.input.textObjects]
    .filter((object) => object.visible)
    .sort((left, right) => left.zIndex - right.zIndex)
    .map((object) => {
      const resolved = resolvedById.get(object.objectId);
      if (!resolved || resolved.lineBoxes.length === 0) return "";
      const centerX = object.transform.x + object.transform.width / 2;
      const centerY = object.transform.y + object.transform.height / 2;
      // The symbol font after the family, as in fontSpec, so the SVG draws the glyphs it measured.
      const common = `font-family="${escapeXml(`"${object.style.fontFamily}", "${SYMBOL_FALLBACK_FAMILY}"`)}" font-size="${svgNumber(resolved.fontSize)}" font-weight="${svgNumber(object.style.weight)}"${object.style.fontStyle === "italic" ? ' font-style="italic"' : ""} text-anchor="start" style="writing-mode:${escapeXml(object.writingMode)}"`;
      const lineText = (line: ResolvedLineBox, paint: string) =>
        `<text x="${svgNumber(line.x)}" y="${svgNumber(line.y + line.height * 0.8)}" ${paint} ${common}>${escapeXml(line.text)}</text>`;
      // Torii's order: the stroke pass for every line first, then the fill pass for every line.
      // One <text> per line with paint-order would let line 2's halo cover line 1's glyphs
      // wherever ascenders and descenders meet, which at this width they do.
      const strokePass = object.style.stroke
        ? resolved.lineBoxes
            .map((line) =>
              lineText(
                line,
                `fill="none" stroke="${escapeXml(object.style.stroke)}" stroke-width="${svgNumber(Math.max(1, resolved.fontSize * STROKE_WIDTH_RATIO))}" stroke-linejoin="round" stroke-linecap="round"`,
              ),
            )
            .join("")
        : "";
      const fillPass = resolved.lineBoxes
        .map((line) =>
          lineText(
            line,
            `fill="${escapeXml(object.style.fill)}" stroke="none"`,
          ),
        )
        .join("");
      return `<g data-text-object-id="${escapeXml(object.objectId)}" transform="rotate(${svgNumber(object.transform.rotationDegrees)} ${svgNumber(centerX)} ${svgNumber(centerY)})"><g data-text-pass="stroke">${strokePass}</g><g data-text-pass="fill">${fillPass}</g></g>`;
    })
    .join("");

  const width = svgNumber(source.width);
  const height = svgNumber(source.height);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" data-scene-content="page-scene-v1"><image data-scene-layer="source" href="${escapeXml(source.href)}" x="0" y="0" width="${width}" height="${height}"/><g data-scene-layer="cleanup">${cleanupMarkup}</g><g data-scene-layer="glyphs">${glyphMarkup}</g></svg>`;
}
