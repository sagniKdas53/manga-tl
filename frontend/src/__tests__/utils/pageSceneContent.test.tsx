import { describe, expect, it } from "vitest";
import {
  outlineInTextFrame,
  renderPageSceneSvg,
  resolvePageScene,
  type PageSceneContentInput,
} from "@manga-library/page-scene";

const measureText = (font: string, text: string) => {
  const fontSize = Number(/(\d+)px/.exec(font)?.[1] ?? 16);
  return text.length * fontSize * 0.5;
};

function sceneInput(): PageSceneContentInput {
  return {
    source: { href: "source.png", width: 100, height: 100 },
    cleanupAssets: [
      {
        cleanupId: "cleanup-dialogue",
        href: "cleanup.png",
        x: 10,
        y: 10,
        width: 40,
        height: 20,
        zIndex: 1,
        visible: true,
      },
    ],
    textObjects: [
      {
        objectId: "rotated-dialogue",
        text: "Hello world",
        transform: { x: 10, y: 10, width: 40, height: 20, rotationDegrees: 15 },
        writingMode: "horizontal-tb",
        alignment: "center",
        style: {
          fontFamily: "Test Font",
          fill: "#111111",
          stroke: "#ffffff",
          weight: 700,
          padding: 2,
        },
        visible: true,
        zIndex: 2,
      },
      {
        objectId: "visible-manual-blank",
        text: "",
        transform: { x: 70, y: 70, width: 10, height: 10, rotationDegrees: 0 },
        writingMode: "horizontal-tb",
        alignment: "start",
        style: {
          fontFamily: "Test Font",
          fill: "#000000",
          stroke: "",
          weight: 400,
          padding: 0,
        },
        visible: true,
        zIndex: 3,
      },
      {
        objectId: "off-page",
        text: "Overflow",
        transform: { x: 88, y: 88, width: 20, height: 20, rotationDegrees: 45 },
        writingMode: "horizontal-tb",
        alignment: "end",
        style: {
          fontFamily: "Test Font",
          fill: "#000000",
          stroke: "",
          weight: 400,
          padding: 0,
        },
        visible: true,
        zIndex: 4,
      },
    ],
  };
}

describe("page-scene content", () => {
  it("resolves source-space lines and reports blank and clipping diagnostics", () => {
    const scene = resolvePageScene(sceneInput(), measureText);

    expect(
      scene.objects.find((object) => object.objectId === "rotated-dialogue")
        ?.lineBoxes,
    ).not.toHaveLength(0);
    expect(
      scene.objects.find((object) => object.objectId === "visible-manual-blank")
        ?.lineBoxes,
    ).toEqual([]);
    expect(scene.diagnostics).toEqual(
      expect.arrayContaining([
        { code: "empty-manual-text", objectId: "visible-manual-blank" },
        { code: "object-clips-page", objectId: "off-page" },
      ]),
    );
  });

  it("renders cleanup before styled glyphs without editor or OCR overlays", () => {
    const scene = resolvePageScene(sceneInput(), measureText);
    const document = new DOMParser().parseFromString(
      renderPageSceneSvg(scene),
      "image/svg+xml",
    );
    const cleanup = document.querySelector('[data-scene-layer="cleanup"]');
    const glyphs = document.querySelector('[data-scene-layer="glyphs"]');
    const text = document.querySelector(
      '[data-text-object-id="rotated-dialogue"] text',
    );

    expect(cleanup?.compareDocumentPosition(glyphs!)).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(
      document
        .querySelector('[data-cleanup-id="cleanup-dialogue"]')
        ?.getAttribute("href"),
    ).toBe("cleanup.png");
    expect(text?.getAttribute("stroke")).toBe("#ffffff");
    // Tracker R2 stroke rule (Torii): every line's halo is painted before any line's fill, with
    // round joins and a width of 15-25 % of the resolved font px -- not 4 %.
    const dialogue = document.querySelector(
      '[data-text-object-id="rotated-dialogue"]',
    );
    const passes = [...(dialogue?.children ?? [])].map((pass) =>
      pass.getAttribute("data-text-pass"),
    );
    expect(passes).toEqual(["stroke", "fill"]);
    const strokeText = dialogue?.querySelector(
      '[data-text-pass="stroke"] text',
    );
    const fillText = dialogue?.querySelector('[data-text-pass="fill"] text');
    expect(strokeText?.getAttribute("fill")).toBe("none");
    expect(strokeText?.getAttribute("stroke-linejoin")).toBe("round");
    const fontSize = Number(strokeText?.getAttribute("font-size"));
    const strokeWidth = Number(strokeText?.getAttribute("stroke-width"));
    expect(strokeWidth).toBeGreaterThanOrEqual(fontSize * 0.15);
    expect(strokeWidth).toBeLessThanOrEqual(fontSize * 0.25);
    expect(fillText?.getAttribute("stroke")).toBe("none");
    expect(fillText?.getAttribute("fill")).not.toBe("none");
    // An object with no stroke colour gets no stroke pass at all.
    const plain = document.querySelector(
      '[data-text-object-id="off-page"] [data-text-pass="stroke"]',
    );
    expect(plain?.children.length ?? 0).toBe(0);
    expect(
      document
        .querySelector('[data-text-object-id="rotated-dialogue"]')
        ?.getAttribute("transform"),
    ).toBe("rotate(15 30 20)");
    expect(document.querySelector('[data-scene-layer="ocr"]')).toBeNull();
    expect(document.querySelector("[data-editor-handle]")).toBeNull();
  });
});

describe("cleanup patches as the editor leaves them (tracker R7)", () => {
  const svgFor = (assets: PageSceneContentInput["cleanupAssets"]) =>
    new DOMParser().parseFromString(
      renderPageSceneSvg(
        resolvePageScene(
          { ...sceneInput(), cleanupAssets: assets },
          measureText,
        ),
      ),
      "image/svg+xml",
    );
  const base = sceneInput().cleanupAssets[0];

  it("stretches a resized patch to its rect and leaves an opaque one without an opacity", () => {
    const image = svgFor([{ ...base, width: 80, height: 10 }]).querySelector(
      '[data-cleanup-id="cleanup-dialogue"]',
    );
    expect(image?.getAttribute("preserveAspectRatio")).toBe("none");
    expect(image?.getAttribute("width")).toBe("80");
    expect(image?.getAttribute("height")).toBe("10");
    expect(image?.hasAttribute("opacity")).toBe(false);
  });

  it("carries a faded patch's opacity and paints overlapping patches in zIndex order", () => {
    const document = svgFor([
      { ...base, cleanupId: "upper", zIndex: 2, opacity: 0.4 },
      { ...base, cleanupId: "lower", zIndex: 1, opacity: 1 },
      { ...base, cleanupId: "hidden", zIndex: 3, visible: false },
    ]);
    const painted = [...document.querySelectorAll("[data-cleanup-id]")].map(
      (image) => image.getAttribute("data-cleanup-id"),
    );
    expect(painted).toEqual(["lower", "upper"]);
    expect(
      document
        .querySelector('[data-cleanup-id="upper"]')
        ?.getAttribute("opacity"),
    ).toBe("0.4");
  });
});

describe("contract rule 8: the editor's typography", () => {
  // Page 30 (2026-10-02): the user set 152 px with auto-size off; the export auto-fitted to 72.
  const page30 = (style: Record<string, unknown>): PageSceneContentInput => ({
    source: { href: "source.png", width: 4961, height: 7016 },
    cleanupAssets: [],
    textObjects: [
      {
        objectId: "text-page-30",
        text: "Where should\n we go eat lunch \ntomorrow?",
        transform: {
          x: 3559,
          y: 538,
          width: 1004,
          height: 1402,
          rotationDegrees: 0,
        },
        writingMode: "horizontal-tb",
        alignment: "center",
        style: {
          fontFamily: "Test Font",
          fill: "#000000",
          stroke: "#e3e3e3",
          weight: 700,
          padding: 4,
          ...style,
        },
        visible: true,
        zIndex: 1,
      },
    ],
  });

  it("draws at the user's fixed size, not the auto-fit one", () => {
    const fitted = resolvePageScene(page30({}), measureText);
    const fixed = resolvePageScene(page30({ fontSize: 152 }), measureText);
    expect(fitted.objects[0].fontSize).toBeLessThanOrEqual(72);
    expect(fixed.objects[0].fontSize).toBe(152);
    expect(fixed.objects[0].lineBoxes.map((line) => line.height)).toEqual(
      fixed.objects[0].lineBoxes.map(() => 152 * 1.2),
    );
    expect(renderPageSceneSvg(fixed)).toContain('font-size="152"');
  });

  it("reports overflow when the fixed size cannot fit the box", () => {
    const scene = resolvePageScene(page30({ fontSize: 900 }), measureText);
    expect(scene.objects[0].fontSize).toBe(900);
    expect(scene.diagnostics).toContainEqual({
      code: "text-overflow",
      objectId: "text-page-30",
    });
  });

  it("sets italic on the glyphs and in the measuring font", () => {
    const fonts: string[] = [];
    const scene = resolvePageScene(
      page30({ fontStyle: "italic" }),
      (font, text) => {
        fonts.push(font);
        return measureText(font, text);
      },
    );
    expect(fonts.every((font) => font.includes("italic"))).toBe(true);
    expect(renderPageSceneSvg(scene)).toContain('font-style="italic"');
  });

  it("wraps an elliptical box inside its ellipse, which narrows the lines", () => {
    const text = "word ".repeat(40).trim();
    const box = { x: 0, y: 0, width: 400, height: 400, rotationDegrees: 0 };
    const input = (shape?: "elliptical"): PageSceneContentInput => ({
      source: { href: "s.png", width: 500, height: 500 },
      cleanupAssets: [],
      textObjects: [
        {
          ...page30({}).textObjects[0],
          text,
          transform: box,
          style: {
            ...page30({}).textObjects[0].style,
            ...(shape ? { shape } : {}),
          },
        },
      ],
    });
    const widest = (scene: ReturnType<typeof resolvePageScene>) =>
      Math.max(...scene.objects[0].lineBoxes.map((line) => line.width));
    const rectangle = resolvePageScene(input(), measureText);
    const ellipse = resolvePageScene(input("elliptical"), measureText);
    expect(ellipse.objects[0].lineBoxes).not.toEqual(
      rectangle.objects[0].lineBoxes,
    );
    expect(widest(ellipse) / ellipse.objects[0].fontSize).toBeLessThanOrEqual(
      widest(rectangle) / rectangle.objects[0].fontSize,
    );
  });

  describe("the balloon outline (contract rule 9, G2)", () => {
    const text = "word ".repeat(40).trim();
    const box = { x: 0, y: 0, width: 400, height: 400, rotationDegrees: 0 };
    // An elliptical element, as the layout stage marks most bubble text.
    const input = (
      maskPolygon?: [number, number][],
    ): PageSceneContentInput => ({
      source: { href: "s.png", width: 500, height: 500 },
      cleanupAssets: [],
      textObjects: [
        {
          ...page30({}).textObjects[0],
          text,
          transform: box,
          style: {
            ...page30({}).textObjects[0].style,
            shape: "elliptical",
            ...(maskPolygon ? { maskPolygon } : {}),
          },
        },
      ],
    });

    it("fits an elliptical element into its balloon, which is wider than the ellipse", () => {
      const balloon: [number, number][] = [
        [0, 100],
        [100, 0],
        [300, 0],
        [400, 100],
        [400, 300],
        [300, 400],
        [100, 400],
        [0, 300],
      ];
      const ellipse = resolvePageScene(input(), measureText);
      const outlined = resolvePageScene(input(balloon), measureText);
      expect(outlined.objects[0].fontSize).toBeGreaterThan(
        ellipse.objects[0].fontSize,
      );
      expect(outlined.objects[0].lineBoxes).not.toEqual(
        ellipse.objects[0].lineBoxes,
      );
    });

    it("ignores an outline narrower than the box, as the editor does", () => {
      const narrow: [number, number][] = [
        [100, 0],
        [300, 0],
        [300, 400],
        [100, 400],
      ];
      expect(resolvePageScene(input(narrow), measureText).objects).toEqual(
        resolvePageScene(input(), measureText).objects,
      );
    });
  });

  it("leaves a scene without the fields exactly as before", () => {
    const before = resolvePageScene(page30({}), measureText);
    const explicitDefaults = resolvePageScene(
      page30({ fontStyle: "normal", shape: "rectangular" }),
      measureText,
    );
    expect(explicitDefaults.objects).toEqual(before.objects);
  });
});

describe("E3: a turned text box fits the outline turned back into its own frame", () => {
  // A lopsided outline in the text's level frame: narrow and to the right at the top.
  const box = { x: 0, y: 0, width: 200, height: 100 };
  const level: [number, number][] = [
    [120, 0],
    [200, 0],
    [200, 100],
    [0, 100],
  ];
  const object = (rotationDegrees: number, outline: [number, number][]) => ({
    objectId: "tilted",
    text: "ab cd",
    transform: { ...box, rotationDegrees },
    writingMode: "horizontal-tb" as const,
    alignment: "center" as const,
    style: {
      fontFamily: "Test Font",
      fill: "#000000",
      stroke: "",
      weight: 400,
      padding: 0,
      fontSize: 10,
      maskPolygon: outline,
    },
    visible: true,
    zIndex: 1,
  });
  const lines = (rotationDegrees: number, outline: [number, number][]) =>
    resolvePageScene(
      {
        source: { href: "source.png", width: 400, height: 400 },
        cleanupAssets: [],
        textObjects: [object(rotationDegrees, outline)],
      },
      measureText,
    ).objects[0].lineBoxes.map((line) => ({
      text: line.text,
      x: Math.round(line.x * 1000) / 1000,
      width: Math.round(line.width * 1000) / 1000,
    }));

  it("turns an outline back to where it was", () => {
    const turned = outlineInTextFrame(level, box, -35);
    const back = outlineInTextFrame(turned, box, 35);
    back.forEach(([x, y], i) => {
      expect(x).toBeCloseTo(level[i][0], 9);
      expect(y).toBeCloseTo(level[i][1], 9);
    });
    expect(outlineInTextFrame(level, box, 0)).toBe(level);
  });

  it("wraps tilted text in a tilted balloon exactly as level text in the level balloon", () => {
    const flat = lines(0, level);
    // The outline matters here: in it the line sits right of centre, in a plain box it doesn't.
    const plain = lines(0, [
      [0, 0],
      [200, 0],
      [200, 100],
      [0, 100],
    ]);
    expect(flat).not.toEqual(plain);
    for (const degrees of [-40, 12, 90]) {
      expect(lines(degrees, outlineInTextFrame(level, box, -degrees))).toEqual(
        flat,
      );
    }
  });

  const fitted = (
    rotationDegrees: number,
    outline: [number, number][] | undefined,
    text: string,
  ) => {
    return resolvePageScene(
      {
        source: { href: "source.png", width: 400, height: 400 },
        cleanupAssets: [],
        textObjects: [
          {
            ...object(rotationDegrees, []),
            text,
            // Sized to fit: the fixed size above would hide which size wins.
            style: {
              ...object(rotationDegrees, []).style,
              fontSize: undefined,
              maskPolygon: outline,
            },
          },
        ],
      },
      measureText,
    ).objects[0];
  };

  it("keeps turned text inside an outline that a bigger size would leave", () => {
    // As wide as the box only along its bottom edge, so big words fit the box and not the outline.
    const narrow: [number, number][] = [
      [80, 0],
      [120, 0],
      [120, 90],
      [200, 100],
      [0, 100],
      [80, 90],
    ];
    const text = "aaaa bbbb cccc";
    const plain = fitted(0, undefined, text);
    // Level text keeps the old rule: the size that ignores the outline still wins.
    expect(fitted(0, narrow, text).fontSize).toBe(plain.fontSize);
    for (const degrees of [-40, 12, 90]) {
      const turned = fitted(
        degrees,
        outlineInTextFrame(narrow, box, -degrees),
        text,
      );
      expect(turned.fontSize).toBeLessThan(plain.fontSize);
      for (const line of turned.lineBoxes) {
        expect(line.x).toBeGreaterThanOrEqual(80);
        expect(line.x + line.width).toBeLessThanOrEqual(120);
      }
    }
  });

  it("ignores a level rectangle around turned text, which is no balloon", () => {
    const detected: [number, number][] = [
      [10, 5],
      [190, 5],
      [190, 95],
      [10, 95],
    ];
    const text = "aaaa bbbb cccc dddd";
    for (const degrees of [-40, 12]) {
      expect(outlineInTextFrame(detected, box, degrees)).toEqual([]);
      expect(fitted(degrees, detected, text)).toEqual(
        fitted(degrees, undefined, text),
      );
    }
    // Turned by a right angle, or drawn along the text, a rectangle still bounds it.
    expect(outlineInTextFrame(detected, box, 90)).toHaveLength(4);
    const turnedAlong = detected.map(([x, y]): [number, number] => [
      x + y / 10,
      y - x / 10,
    ]);
    expect(outlineInTextFrame(turnedAlong, box, 12)).toHaveLength(4);
  });
});
