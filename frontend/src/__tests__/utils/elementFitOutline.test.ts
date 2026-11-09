import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  outlineInTextFrame,
  resolvePageScene,
} from "@manga-library/page-scene";
import { elementFit } from "../../utils/elementFit";
import type { LayerElement } from "../../types";

const measureText = (font: string, text: string) =>
  text.length * Number(/(\d+)px/.exec(font)?.[1] ?? 16) * 0.5;

describe("E3: the editor turns the outline back like the scene does", () => {
  beforeEach(() => {
    const context = {
      font: "",
      measureText(text: string) {
        return { width: measureText(this.font, text) };
      },
    };
    const create = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation((tag: string) =>
      tag === "canvas"
        ? ({ getContext: () => context } as unknown as HTMLCanvasElement)
        : create(tag),
    );
  });
  afterEach(() => vi.restoreAllMocks());

  const box = { x: 40, y: 60, width: 200, height: 100 };
  const level: [number, number][] = [
    [160, 60],
    [240, 60],
    [240, 160],
    [40, 160],
  ];
  const geometry = {
    paddingPercent: 0,
    paddingMaxPx: 0,
    paddingMinPx: 0,
    safetyPercent: 100,
  };

  it.each([-40, 12, 90])(
    "at %s° the editor and the scene place the same lines",
    (degrees) => {
      const outline = outlineInTextFrame(level, box, -degrees);
      const element = {
        id: "e",
        text: "ab cd",
        x: box.x,
        y: box.y,
        maxWidth: box.width,
        maxHeight: box.height,
        rotation: degrees,
        font: "Test Font",
        size: 10,
        autoSize: true,
        maskPolygon: JSON.stringify(outline),
      } as unknown as LayerElement;
      const editor = elementFit(element, geometry);
      const scene = resolvePageScene(
        {
          source: { href: "s.png", width: 400, height: 400 },
          cleanupAssets: [],
          textObjects: [
            {
              objectId: "e",
              text: "ab cd",
              transform: { ...box, rotationDegrees: degrees },
              writingMode: "horizontal-tb",
              alignment: "center",
              style: {
                fontFamily: "Test Font",
                fill: "#000",
                stroke: "",
                weight: 400,
                padding: 0,
                maskPolygon: outline,
              },
              visible: true,
              zIndex: 1,
            },
          ],
        },
        measureText,
      ).objects[0];
      expect(editor.fit.lines).toEqual(scene.lineBoxes.map((l) => l.text));
      expect(editor.fontSize).toBe(scene.fontSize);
      // The line sits where the level outline puts it: right of the box's centre.
      expect(editor.fit.lineCenters?.[0] ?? 0).toBeGreaterThan(
        box.x + box.width / 2 + 1,
      );
    },
  );
});
