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

  const both = (degrees: number, outline: [number, number][], text: string) => {
    const element = {
      id: "e",
      text,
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
            text,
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
    return { editor, scene };
  };

  it.each([-40, 12, 90])(
    "at %s° the editor and the scene place the same lines",
    (degrees) => {
      const { editor, scene } = both(
        degrees,
        outlineInTextFrame(level, box, -degrees),
        "ab cd",
      );
      expect(editor.fit.lines).toEqual(scene.lineBoxes.map((l) => l.text));
      expect(editor.fontSize).toBe(scene.fontSize);
      // The line sits where the level outline puts it: right of the box's centre.
      expect(editor.fit.lineCenters?.[0] ?? 0).toBeGreaterThan(
        box.x + box.width / 2 + 1,
      );
    },
  );

  // Narrow all the way down, as wide as the box only at the bottom edge: a big size leaves it.
  const narrow: [number, number][] = [
    [120, 60],
    [160, 60],
    [160, 150],
    [240, 160],
    [40, 160],
    [120, 150],
  ];
  const rectangle: [number, number][] = [
    [50, 65],
    [230, 65],
    [230, 155],
    [50, 155],
  ];
  it.each([
    ["an outline a big size would leave", outlineInTextFrame(narrow, box, -12)],
    ["a level rectangle", rectangle],
  ])("agrees with the scene on turned text in %s", (_name, outline) => {
    const { editor, scene } = both(12, outline, "aaaa bbbb cccc");
    expect(editor.fontSize).toBe(scene.fontSize);
    expect(editor.fit.lines).toEqual(scene.lineBoxes.map((l) => l.text));
  });
});
