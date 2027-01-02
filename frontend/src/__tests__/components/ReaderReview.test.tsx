import React from "react";
import { render, screen, fireEvent, within } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import ReaderRightSidebar, {
  type ReaderRightSidebarProps,
} from "../../components/ReaderRightSidebar";
import ReaderTopNav from "../../components/ReaderTopNav";
import { inReadingOrder, regionRowStatus } from "../../utils/regionReview";
import {
  regionIssue,
  regionIssues,
  translationElementByRegion,
} from "../../utils/regionIssues";
import { ReviewPanel, MergePanel } from "../../components/ReaderIssues";
import { useReviewTally } from "../../hooks/useReviewTally";
import type { RegionIssue } from "../../utils/regionIssues";
import type { Layer, LayerElement, OcrRegion } from "../../types";

const region = (id: string, order: number, extra: Partial<OcrRegion> = {}) =>
  ({
    id,
    text: `source ${order}`,
    bubbleReadingOrder: order,
    bboxX: 0,
    bboxY: 0,
    bboxW: 10,
    bboxH: 10,
    detectedLanguage: "ja",
    ...extra,
  }) as unknown as OcrRegion;

const element = (
  id: string,
  regionId: string,
  text: string | null,
  visible: boolean,
) =>
  ({
    id,
    regionId,
    text,
    visible,
    x: 0,
    y: 0,
    maxWidth: 10,
    maxHeight: 10,
  }) as unknown as LayerElement;

function sidebarProps(
  overrides: Partial<ReaderRightSidebarProps>,
): ReaderRightSidebarProps {
  return {
    selectedItem: null,
    setSelectedItem: vi.fn(),
    activeLayerId: null,
    setActiveLayerId: vi.fn(),
    sortedLayers: [],
    layers: [],
    manuallyShownOcrLayers: new Set<string>(),
    cleanScanlationView: false,
    handleMoveLayer: vi.fn(),
    handleCreateTranslationLayer: vi.fn(),
    handleCreateSfxLayer: vi.fn(),
    handleToggleLayerVisibility: vi.fn(),
    handleCloneLayer: vi.fn(),
    handleDeleteLayer: vi.fn(),
    handleAddNewElement: vi.fn(),
    handleLaunchEyeDropper: vi.fn(),
    handleRedoPageOcr: vi.fn(),
    isRedoingPageOcr: false,
    handleRedoPageTranslation: vi.fn(),
    isRedoingPageTranslation: false,
    handleExportPng: vi.fn(),
    handleExportZip: vi.fn(),
    interactionMode: "none",
    setInteractionMode: vi.fn(),
    undoStack: [],
    handleUndo: vi.fn(),
    handleEnterReshapeMode: vi.fn(),
    handleUpdateSelectedElement: vi.fn(),
    dirtyElements: new Set<string>(),
    handleSaveElementChanges: vi.fn(),
    handleSetElementVisibility: vi.fn(),
    handleDeleteElement: vi.fn(),
    ocrRegions: [],
    isRedoingRegionOcr: false,
    handleRedoRegion: vi.fn(),
    isRedoingRegionTl: false,
    issues: [],
    onSelectIssue: vi.fn(),
    onStepIssue: vi.fn(),
    handleRegionAction: vi.fn(),
    handleSaveIssueTranslation: vi.fn(),
    handleSaveSourceText: vi.fn(),
    isReviewingRegion: false,
    mergeMode: false,
    mergeSelection: [],
    onToggleMergeMode: vi.fn(),
    onToggleMergeRegion: vi.fn(),
    onConfirmMerge: vi.fn(),
    isMerging: false,
    ...overrides,
  } as ReaderRightSidebarProps;
}

function sidebar(overrides: Partial<ReaderRightSidebarProps>) {
  const props = sidebarProps(overrides);
  render(<ReaderRightSidebar {...props} />);
  return props;
}

describe("region review helpers", () => {
  it("orders elements by their region's reading order", () => {
    const regions = new Map([
      ["a", region("a", 2)],
      ["b", region("b", 1)],
    ]);
    const sorted = inReadingOrder(
      [element("e1", "a", "x", true), element("e2", "b", "y", true)],
      regions,
    );
    expect(sorted.map((e) => e.id)).toEqual(["e2", "e1"]);
  });

  it("names why a row is not drawn", () => {
    const hidden = (text: string | null) => element("e", "r", text, false);
    expect(
      regionRowStatus(region("r", 1, { qaStatus: "rejected" }), hidden("x")),
    ).toEqual({ label: "Rejected", tone: "muted" });
    expect(
      regionRowStatus(region("r", 1, { qaStatus: "reject_sfx" }), hidden("x")),
    ).toEqual({ label: "SFX", tone: "muted" });
    expect(
      regionRowStatus(
        region("r", 1, { translationFailed: true }),
        hidden(null),
      ),
    ).toEqual({ label: "Failed", tone: "warning" });
    expect(regionRowStatus(region("r", 1), hidden(null))).toEqual({
      label: "Not translated",
      tone: "muted",
    });
    expect(
      regionRowStatus(
        region("r", 1, { qaStatus: "cleanup_review" }),
        element("e", "r", "Hello", true),
      ),
    ).toEqual({ label: "Review", tone: "warning" });
    expect(
      regionRowStatus(region("r", 1), element("e", "r", "Hello", true)),
    ).toBeNull();
  });
});

describe("Reader review UI", () => {
  it("lists every region, numbered in reading order, with reasons", () => {
    const regions = [
      region("r1", 1, { qaStatus: "rejected" }),
      region("r2", 2),
      region("r3", 3, { qaStatus: "reject_sfx" }),
    ];
    const layer = {
      id: "tl",
      type: "translation",
      visible: true,
      zOrder: 2,
      metadataJson: {},
    } as unknown as Layer;
    const elements = [
      element("e3", "r3", "Bang", false),
      element("e2", "r2", "Hello", true),
      element("e1", "r1", null, false),
    ];
    sidebar({
      ocrRegions: regions,
      sortedLayers: [{ layer, elements }],
      layers: [{ layer, elements }],
      activeLayerId: "tl",
    });
    fireEvent.click(screen.getByText(/3 elements/));

    const rows = screen.getAllByText(/^#\d$/).map((n) => n.textContent);
    expect(rows).toEqual(["#1", "#2", "#3"]);
    expect(screen.getByText("Rejected")).toBeInTheDocument();
    const sfxRow = screen.getByText("Bang").parentElement as HTMLElement;
    expect(within(sfxRow).getByText("SFX")).toBeInTheDocument();
    // A row with no translation still shows what OCR read there.
    expect(screen.getByText("source 1")).toBeInTheDocument();
  });

  it("offers the issue's quick resolutions in the inspector", () => {
    const flagged = region("r1", 4, {
      qaStatus: "cleanup_review",
      qaFeedback: "CTD found no glyphs inside the region.",
    });
    const tl = element("e1", "r1", "Hello", true);
    const issue = regionIssue(flagged, tl, false)!;
    const props = sidebar({
      ocrRegions: [flagged],
      issues: [issue],
      selectedItem: {
        id: "region-r1",
        isConversation: false,
        regions: [flagged],
        bboxX: 0,
        bboxY: 0,
        bboxW: 10,
        bboxH: 10,
      },
    });
    const card = screen.getByRole("status");
    expect(
      within(card).getByText("#4 · No lettering found here"),
    ).toBeInTheDocument();
    // The raw detector text is behind "Details", not the headline.
    expect(within(card).queryByText(/CTD found no glyphs/)).toBeNull();
    fireEvent.click(within(card).getByText("Details"));
    expect(within(card).getByText(/CTD found no glyphs/)).toBeInTheDocument();

    fireEvent.click(within(card).getByText("Cover with plain mask"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(flagged, "mask", tl);
    fireEvent.click(within(card).getByText("Keep original"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(
      flagged,
      "reject",
      tl,
    );
    fireEvent.click(within(card).getByText("Delete region"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(
      flagged,
      "delete",
      tl,
    );

    fireEvent.click(within(card).getByText("Type translation"));
    fireEvent.change(within(card).getByLabelText("Translation"), {
      target: { value: "A shop sign" },
    });
    fireEvent.click(within(card).getByText("Save"));
    expect(props.handleSaveIssueTranslation).toHaveBeenCalledWith(
      issue,
      "A shop sign",
    );
  });

  it("offers Merge with #N and Keep as is on text too small to read", () => {
    const column = region("r9", 9, { bubbleId: "b1" });
    const mate = region("r5", 5, { bubbleId: "b1" });
    const tl = element("e9", "r9", "Hello", true);
    const issue = regionIssue(column, tl, false, undefined, {
      fontSize: 6,
      sourceSize: 30,
      mergeWith: mate,
    })!;
    const props = sidebar({
      ocrRegions: [column, mate],
      issues: [issue],
      selectedItem: {
        id: "region-r9",
        isConversation: false,
        regions: [column],
        bboxX: 0,
        bboxY: 0,
        bboxW: 10,
        bboxH: 10,
      },
    });
    const card = screen.getByRole("status");
    expect(
      within(card).getByText("#9 · Text too small to read"),
    ).toBeInTheDocument();
    fireEvent.click(within(card).getByText("Merge with #5"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(column, "merge", tl);
    fireEvent.click(within(card).getByText("Keep as is"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(column, "keep", tl);
  });

  it("shows a review chip in the top bar only when something needs a look", () => {
    const onReviewClick = vi.fn();
    const { rerender } = render(
      <ReaderTopNav
        title="t"
        onBack={vi.fn()}
        onToggleLeftSidebar={vi.fn()}
        onToggleRightSidebar={vi.fn()}
        reviewCount={0}
        onReviewClick={onReviewClick}
      />,
    );
    expect(screen.queryByText(/to review/)).toBeNull();
    rerender(
      <ReaderTopNav
        title="t"
        onBack={vi.fn()}
        onToggleLeftSidebar={vi.fn()}
        onToggleRightSidebar={vi.fn()}
        reviewCount={2}
        onReviewClick={onReviewClick}
      />,
    );
    fireEvent.click(screen.getByText("2 to review"));
    expect(onReviewClick).toHaveBeenCalledOnce();
  });
});

describe("issues view", () => {
  const tl = (
    id: string,
    regionId: string,
    text: string | null,
    visible = true,
  ) => element(id, regionId, text, visible);

  it("names what is wrong and never counts settled regions", () => {
    const regions = [
      region("a", 3, {
        qaStatus: "manual_review",
        qaFeedback: "Fragment 「ほまみむ」; this bubble is a single sentence.",
      }),
      region("b", 1, { translationFailed: true }),
      region("c", 2),
      region("d", 4, { qaStatus: "rejected" }),
      region("e", 5, { qaStatus: "reject_sfx" }),
      region("f", 6, { qaStatus: "passed" }),
      region("g", 7, { qaStatus: "passed" }),
    ];
    const elements = new Map([
      ["a", tl("ea", "a", "I'd like to")],
      ["b", tl("eb", "b", null, false)],
      ["f", tl("ef", "f", "Too long for its box")],
      ["g", tl("eg", "g", "Fine")],
    ]);
    const issues = regionIssues(regions, elements, new Set(["ef"]));
    expect(issues.map((i) => [i.region.id, i.kind])).toEqual([
      ["b", "failed"],
      ["c", "untranslated"],
      ["a", "qa"],
      ["f", "overflow"],
    ]);
    expect(issues[2].hint).toMatch(/Merge regions/);
    expect(issues[3].actions).toEqual(["fit", "edit", "mask", "keep"]);
    // A plate needs text over it to be drawn, so an untranslated region is not offered one.
    expect(issues[1].actions).not.toContain("mask");
  });

  it("corrects the source text of a flagged region", () => {
    const flagged = region("r1", 2, { qaStatus: "manual_review" });
    const issue = regionIssue(flagged, element("e1", "r1", "Hi", true), false)!;
    const props = sidebar({
      ocrRegions: [flagged],
      issues: [issue],
      selectedItem: {
        id: "region-r1",
        isConversation: false,
        regions: [flagged],
        bboxX: 0,
        bboxY: 0,
        bboxW: 10,
        bboxH: 10,
      },
    });
    const card = screen.getByRole("status");
    fireEvent.click(within(card).getByText("Type source text"));
    const field = within(card).getByLabelText("Source text");
    expect(field).toHaveValue("source 2");
    fireEvent.change(field, { target: { value: "正しい文" } });
    fireEvent.click(within(card).getByText("Save"));
    expect(props.handleSaveSourceText).toHaveBeenCalledWith(issue, "正しい文");
  });

  it("offers the plain mask on a region nothing flagged", () => {
    const fine = region("r1", 1, { qaStatus: "passed" });
    const tlLayer = {
      id: "tl",
      type: "translation",
      visible: true,
      zOrder: 2,
    } as unknown as Layer;
    const drawn = element("e1", "r1", "Hello", true);
    const props = sidebar({
      ocrRegions: [fine],
      layers: [{ layer: tlLayer, elements: [drawn] }],
      selectedItem: {
        id: "region-r1",
        isConversation: false,
        regions: [fine],
        bboxX: 0,
        bboxY: 0,
        bboxW: 10,
        bboxH: 10,
      },
    });
    fireEvent.click(screen.getByText("Cover with plain mask"));
    expect(props.handleRegionAction).toHaveBeenCalledWith(fine, "mask", drawn);
  });

  it("resolves each region to the element that is drawn", () => {
    const layer = (id: string, zOrder: number, visible: boolean) =>
      ({ id, type: "translation", visible, zOrder }) as unknown as Layer;
    const map = translationElementByRegion([
      { layer: layer("base", 1, true), elements: [tl("old", "r", "old")] },
      { layer: layer("redo", 2, true), elements: [tl("new", "r", "new")] },
      { layer: layer("hidden", 3, false), elements: [tl("gone", "r", "gone")] },
    ]);
    expect(map.get("r")?.id).toBe("new");
  });

  it("lists issues and opens one on click", () => {
    const onSelect = vi.fn();
    const issue = regionIssue(region("a", 2), undefined, false)!;
    render(
      <ReviewPanel
        rows={[{ issue, settled: false }]}
        onSelect={onSelect}
      />,
    );
    fireEvent.click(screen.getByText("Not translated"));
    expect(onSelect).toHaveBeenCalledWith(issue);
  });

  it("shows one kind of issue at a time when asked", () => {
    const a = regionIssue(region("a", 1), undefined, false)!;
    const b = regionIssue(
      region("b", 2),
      element("eb", "b", "Hello there", true),
      true,
    )!;
    expect(a.kind).not.toBe(b.kind);
    render(
      <ReviewPanel
        rows={[
          { issue: a, settled: false },
          { issue: b, settled: false },
        ]}
        onSelect={vi.fn()}
      />,
    );
    const list = screen.getByRole("list", { name: "Issues on this page" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: /^Not translated/ }));
    expect(within(list).getAllByRole("listitem")).toHaveLength(1);
    expect(within(list).getByText(a.title)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^All/ }));
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
  });

  it("says why there is nothing to review while no translation layer is shown", () => {
    render(
      <ReviewPanel
        rows={[]}
        hidden
        onSelect={vi.fn()}
      />,
    );
    expect(
      screen.getByText("Show a translation layer to review this page."),
    ).toBeInTheDocument();
  });

  it("keeps the tally while an issue is open in the inspector, and stays on Review once all are settled", () => {
    // The real flow: the tally lives in the Reader, and the Review tab unmounts while the
    // inspector shows the issue being settled.
    const ra = region("a", 1);
    const rb = region("b", 2);
    const a = regionIssue(ra, undefined, false)!;
    const b = regionIssue(rb, undefined, false)!;
    const regionIds = new Set(["a", "b"]);
    const Harness: React.FC<{
      issues: RegionIssue[];
      selectedItem: ReaderRightSidebarProps["selectedItem"];
    }> = ({ issues, selectedItem }) => {
      const tally = useReviewTally({
        pageId: "p1",
        issues,
        regionIds,
        reviewable: true,
      });
      return (
        <ReaderRightSidebar
          {...sidebarProps({
            ocrRegions: [ra, rb],
            issues,
            reviewRows: tally.rows,
            selectedItem,
          })}
        />
      );
    };
    const open = (r: OcrRegion) => ({
      id: `region-${r.id}`,
      isConversation: false,
      regions: [r],
      bboxX: 0,
      bboxY: 0,
      bboxW: 10,
      bboxH: 10,
      originalRegion: r,
    });
    const { rerender } = render(
      <Harness
        issues={[a, b]}
        selectedItem={null}
      />,
    );
    // Layers is the default tab; the user opens Review.
    expect(screen.getByRole("tab", { name: "Layers" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    fireEvent.click(screen.getByRole("tab", { name: /Review/ }));
    expect(screen.getByText("2 to review")).toBeInTheDocument();

    // #1 is opened in the inspector and settled there, then the inspector closes.
    rerender(
      <Harness
        issues={[a, b]}
        selectedItem={open(ra)}
      />,
    );
    rerender(
      <Harness
        issues={[b]}
        selectedItem={open(rb)}
      />,
    );
    rerender(
      <Harness
        issues={[b]}
        selectedItem={null}
      />,
    );
    expect(screen.getByText("#1 settled")).toBeInTheDocument();
    expect(screen.getByText("1 to review")).toBeInTheDocument();

    // The last one: Review stays the open tab (the inspector came and went), and says so.
    rerender(
      <Harness
        issues={[]}
        selectedItem={null}
      />,
    );
    expect(screen.getByRole("tab", { name: /Review/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByText("All 2 settled")).toBeInTheDocument();
  });

  it("merges only once two pieces are picked", () => {
    const onToggle = vi.fn();
    const onMerge = vi.fn();
    const regions = [region("a", 4), region("b", 5), region("c", 6)];
    const { rerender } = render(
      <MergePanel
        regions={regions}
        selected={["a"]}
        busy={false}
        preview={null}
        onToggle={onToggle}
        onMerge={onMerge}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByRole("button", { name: "Merge" })).toBeDisabled();
    fireEvent.click(screen.getByLabelText("Region 5"));
    expect(onToggle).toHaveBeenCalledWith("b");
    rerender(
      <MergePanel
        regions={regions}
        selected={["a", "b"]}
        busy={false}
        preview={null}
        onToggle={onToggle}
        onMerge={onMerge}
        onCancel={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Merge 2 pieces" }));
    expect(onMerge).toHaveBeenCalledOnce();
  });

  it("shows the order the merge will read the pieces in, not their numbers", () => {
    // Ch.3 p2's shape: OCR numbered the top halves of two columns #3 and #4 and their bottom
    // halves #8 and #9; the merge reads each column top to bottom.
    const regions = [
      region("r3", 3, { text: "あい" }),
      region("r4", 4, { text: "けこ" }),
      region("r8", 8, { text: "うえおかきく" }),
      region("r9", 9, { text: "さしす" }),
    ];
    const selected = ["r3", "r4", "r8", "r9"];
    const { rerender } = render(
      <MergePanel
        regions={regions}
        selected={selected}
        busy={false}
        preview={null}
        onToggle={vi.fn()}
        onMerge={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    const preview = screen.getByRole("region", { name: "Merge preview" });
    expect(preview).toHaveTextContent("Working out the order");
    rerender(
      <MergePanel
        regions={regions}
        selected={selected}
        busy={false}
        preview={{
          order: ["r3", "r8", "r4", "r9"],
          text: "あいうえおかきくけこさしす",
        }}
        onToggle={vi.fn()}
        onMerge={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(preview).toHaveTextContent("#3 → #8 → #4 → #9");
    expect(preview).toHaveTextContent("あいうえおかきくけこさしす");
    // A preview for an older pick is not shown as if it were this one.
    rerender(
      <MergePanel
        regions={regions}
        selected={["r3", "r4", "r8"]}
        busy={false}
        preview={{
          order: ["r3", "r8", "r4", "r9"],
          text: "あいうえおかきくけこさしす",
        }}
        onToggle={vi.fn()}
        onMerge={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("region", { name: "Merge preview" }),
    ).toHaveTextContent("Working out the order");
  });

  it("offers the rest of a picked piece's balloon, never a settled region", () => {
    const onToggle = vi.fn();
    render(
      <MergePanel
        regions={[
          region("a", 3, { bubbleId: "bubble_2" }),
          region("b", 4, { bubbleId: "bubble_2" }),
          region("c", 5, { bubbleId: "bubble_2" }),
          region("sfx", 6, { bubbleId: "bubble_2", qaStatus: "reject_sfx" }),
          region("other", 7, { bubbleId: "bubble_0" }),
        ]}
        selected={["a"]}
        busy={false}
        preview={null}
        onToggle={onToggle}
        onMerge={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", {
        name: "Add the other 2 pieces in this balloon",
      }),
    );
    expect(onToggle.mock.calls).toEqual([["b"], ["c"]]);
  });
});
