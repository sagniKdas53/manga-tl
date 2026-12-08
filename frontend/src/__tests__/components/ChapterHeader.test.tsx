import { render, screen, fireEvent } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import ChapterHeader, {
  type ChapterHeaderProps,
} from "../../components/ChapterHeader";

vi.mock("../../utils", () => ({
  safeFetch: () =>
    Promise.resolve({
      ok: true,
      json: () => Promise.resolve({}),
    }),
}));

const defaultProps: ChapterHeaderProps = {
  selectedSeries: {
    id: "s1",
    title: "One Piece",
    originalLanguage: "ja",
    readingDirection: "rtl",
  },
  selectedChapter: {
    id: "c1",
    seriesId: "s1",
    chapterNumber: 1,
    title: "Romance Dawn",
    pageCount: 42,
    useFallbackModels: true,
    resolvedUseFallbackModels: true,
    useContextMemory: true,
  },
  onBack: vi.fn(),
  onEditClick: vi.fn(),
  onImportClick: vi.fn(),
  onExportClick: vi.fn(),
  onExportProjectClick: vi.fn(),
  onReexportClick: vi.fn(),
  onClearExportsClick: vi.fn(),
  onUploadClick: vi.fn(),
  onDeleteClick: vi.fn(),
  isImporting: false,
  mode: "dark",
};

describe("ChapterHeader", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("renders chapter title and series info", () => {
    render(<ChapterHeader {...defaultProps} />);
    expect(screen.getByRole("heading", { name: "Chapter 1" })).toBeDefined();
    // The series name appears twice: the back link and the Series row.
    expect(screen.getAllByText(/One Piece/).length).toBe(2);
    expect(screen.getByText("Romance Dawn")).toBeDefined();
  });

  it("renders page count", () => {
    render(<ChapterHeader {...defaultProps} />);
    const pageChips = screen.getAllByText("42");
    expect(pageChips.length).toBeGreaterThan(0);
  });

  it("renders page count of 0 when undefined", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          pageCount: undefined,
        }}
      />,
    );
    expect(screen.getByText("0")).toBeDefined();
  });

  it("says page context is on, in words", () => {
    render(<ChapterHeader {...defaultProps} />);
    expect(
      screen.getByText("On, the previous page is sent along"),
    ).toBeDefined();
    // Fallback models set on the chapter itself: no "from series" note.
    expect(screen.queryByText("from series")).toBeNull();
  });

  it("renders context injection Disabled when useContextMemory is false", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          useContextMemory: false,
        }}
      />,
    );
    expect(screen.getByText("Off")).toBeDefined();
  });

  it("renders fallback models Disabled when false", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          useFallbackModels: false,
          resolvedUseFallbackModels: false,
        }}
      />,
    );
    expect(screen.getAllByText("Off").length).toBeGreaterThanOrEqual(1);
  });

  it("calls onBack when back button clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByRole("button", { name: "Back to series" }));
    expect(defaultProps.onBack).toHaveBeenCalledTimes(1);
  });

  it("goes back to the library from a one-shot (#216)", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedSeries={{ ...defaultProps.selectedSeries, kind: "oneshot" }}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Back to library" }));
    expect(defaultProps.onBack).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("button", { name: "Back to library" }),
    ).toHaveTextContent("Library");
  });

  it("offers Move… in the more-actions menu (#218)", () => {
    const onMoveClick = vi.fn();
    render(
      <ChapterHeader
        {...defaultProps}
        onMoveClick={onMoveClick}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "more actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Move…" }));
    expect(onMoveClick).toHaveBeenCalledTimes(1);
  });

  it("calls onEditClick when edit button clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByTitle("Edit Chapter Name & Number"));
    expect(defaultProps.onEditClick).toHaveBeenCalledTimes(1);
  });

  it("calls onUploadClick when Upload pages clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByText("Upload pages"));
    expect(defaultProps.onUploadClick).toHaveBeenCalledTimes(1);
  });

  it("calls onImportClick when Import Project clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByText("Import project (ZIP)"));
    expect(defaultProps.onImportClick).toHaveBeenCalledTimes(1);
  });

  it("disables import and shows Importing... when isImporting", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        isImporting={true}
      />,
    );
    expect(screen.getByText("Importing…")).toBeDefined();
  });

  it("calls onExportClick when Export Chapter clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByText("Export chapter (ZIP)"));
    expect(defaultProps.onExportClick).toHaveBeenCalledTimes(1);
  });

  it("calls onExportProjectClick when Export project clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByText("Export project (ZIP)"));
    expect(defaultProps.onExportProjectClick).toHaveBeenCalledTimes(1);
  });

  it("calls onDeleteClick when Delete chapter clicked", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByRole("button", { name: /Delete chapter/ }));
    expect(defaultProps.onDeleteClick).toHaveBeenCalledTimes(1);
  });

  it("opens overflow menu and triggers Clear Exports", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByLabelText("more actions"));
    fireEvent.click(screen.getByText("Delete saved exports"));
    expect(defaultProps.onClearExportsClick).toHaveBeenCalledTimes(1);
  });

  it("opens overflow menu and triggers Force Re-export", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByLabelText("more actions"));
    fireEvent.click(screen.getByText("Build a new export"));
    expect(defaultProps.onReexportClick).toHaveBeenCalledTimes(1);
  });

  it("closes overflow menu via Escape", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByLabelText("more actions"));
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  });

  it("renders cover image when coverImageUrl present", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          coverImageUrl: "http://example.com/cover.webp",
        }}
      />,
    );
    expect(screen.getByAltText("Romance Dawn")).toBeDefined();
  });

  it("renders resolved OCR chips", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          resolvedOcr: {
            provider: "openrouter",
            model: "ocr-model",
            source: "chapter" as const,
          },
        }}
      />,
    );
    expect(screen.getByText("ocr-model")).toBeDefined();
    expect(screen.getByText("openrouter")).toBeDefined();
    // Set on the chapter itself: the pill says so.
    expect(screen.getByText("set here")).toBeDefined();
  });

  it("renders resolved translation chips", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          resolvedTranslation: {
            provider: "gemini",
            model: "gemini-flash",
            source: "series" as const,
          },
        }}
      />,
    );
    expect(screen.getByText("Translation")).toBeDefined();
    expect(screen.getByText("gemini-flash")).toBeDefined();
    expect(screen.getByText("gemini")).toBeDefined();
    // Inherited: the pill names the level it came from.
    expect(screen.getByText("from series")).toBeDefined();
    expect(screen.queryByText("set here")).toBeNull();
  });

  it("renders resolved QA chips", () => {
    render(
      <ChapterHeader
        {...defaultProps}
        selectedChapter={{
          ...defaultProps.selectedChapter,
          resolvedQa: {
            provider: "openai",
            llmModel: "gpt-4",
            vlmModel: "gpt-4v",
            mode: "hybrid",
            source: "chapter" as const,
          },
        }}
      />,
    );
    expect(screen.getByText("hybrid")).toBeDefined();
    expect(screen.getByText("QA text")).toBeDefined();
    expect(screen.getByText("gpt-4")).toBeDefined();
    expect(screen.getByText("QA vision")).toBeDefined();
    expect(screen.getByText("gpt-4v")).toBeDefined();
  });

  it("closes menus via Escape key", () => {
    render(<ChapterHeader {...defaultProps} />);
    fireEvent.click(screen.getByLabelText("more actions"));
    fireEvent.keyDown(document.body, { key: "Escape" });
  });
});
