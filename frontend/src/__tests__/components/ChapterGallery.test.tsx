import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import ChapterGallery from "../../components/ChapterGallery";
import type { Series } from "../../types";

const mockNavigate = vi.fn();
vi.mock("react-router-dom", () => ({
  useNavigate: () => mockNavigate,
}));

const mockSafeFetch = vi.fn();
vi.mock("../../utils", () => ({
  safeFetch: (url: string, ...args: unknown[]) => {
    if (typeof url === "string" && url.includes("/api/settings")) {
      return Promise.resolve({
        ok: true,
        json: () =>
          Promise.resolve({
            ocrProvider: "local",
            ocrVlmModelList: ["model-ocr-1"],
            tlProvider: "openrouter",
            tlLlmModelList: ["model-tl-1"],
            qaProvider: "openrouter",
            qaLlmModelList: ["model-qa-llm-1"],
            qaVlmModelList: ["model-qa-vlm-1"],
            useFallbackModels: true,
          }),
      });
    }
    return mockSafeFetch(url, ...args);
  },
  toSlug: (s: string) => s.toLowerCase().replace(/\s+/g, "-"),
  getContextPath: () => "",
}));

const mockShowToast = vi.fn();
vi.mock("../../components/ToastContext", () => ({
  useToast: () => ({
    showToast: mockShowToast,
  }),
}));

vi.mock("../../components/UploadContext", () => ({
  useUploadQueue: () => ({
    addItems: vi.fn(),
    updateItem: vi.fn(),
  }),
  useUploadDispatch: () => ({
    addItems: vi.fn(),
    updateItem: vi.fn(),
    clearCompleted: vi.fn(),
    dismiss: vi.fn(),
  }),
  UploadQueueItem: {} as unknown,
}));

describe("ChapterGallery Component", () => {
  const mockUser = {
    id: "1",
    username: "testuser",
    email: "test@test.com",
    displayName: "testuser",
    role: "translator",
    token: "token123",
  };

  const mockSeries = {
    id: "s1",
    title: "One Piece",
    coverImageUrl: "http://example.com/op.jpg",
    readingDirection: "rtl",
    originalLanguage: "ja",
    sourceLanguage: "ja",
    targetLanguage: "en",
    chaptersCount: 1,
    imageId: "img1",
    slug: "one-piece",
  };

  const mockChapter = {
    id: "c1",
    seriesId: "s1",
    chapterNumber: 1,
    title: "Romance Dawn",
    status: "PENDING",
    pagesCount: 1,
  };

  const mockPages = [
    {
      id: "p1",
      chapterId: "c1",
      pageNumber: 1,
      imageId: "img1",
      filename: "page1.jpg",
      status: "PENDING",
      imagePath: "/path/to/img",
      processingProgress: 0,
      url: "http://example.com/p1.jpg",
    },
  ];

  const mockSetSelectedChapter = vi.fn();
  const mockSetPages = vi.fn();
  const mockOnLoadMorePages = vi.fn();
  const mockRefreshPages = vi.fn().mockResolvedValue(undefined);
  const mockOnToggleSort = vi.fn();
  const mockOnSelectPage = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    mockSafeFetch.mockReset();
    mockShowToast.mockReset();
  });

  const renderGallery = (series: Series = mockSeries) =>
    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={series}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

  const deleteChapter = () => {
    fireEvent.click(screen.getByRole("button", { name: "Delete chapter" }));
    const confirm = screen.getAllByRole("button", { name: "Delete Chapter" });
    fireEvent.click(confirm[confirm.length - 1]);
  };

  it("deletes a chapter through the series chapter route", async () => {
    mockSafeFetch.mockResolvedValue({ ok: true });
    renderGallery();
    deleteChapter();
    await waitFor(() =>
      expect(mockSafeFetch).toHaveBeenCalledWith("/api/series/chapters/c1", {
        method: "DELETE",
        headers: { Authorization: "Bearer token123" },
      }),
    );
    expect(mockNavigate).toHaveBeenCalledWith(
      expect.stringMatching(/^\/series\/s1\//),
    );
  });

  it("goes back to the library after deleting a one-shot's chapter (#216)", async () => {
    mockSafeFetch.mockResolvedValue({ ok: true });
    renderGallery({ ...mockSeries, kind: "oneshot" });
    deleteChapter();
    await waitFor(() => expect(mockNavigate).toHaveBeenCalledWith("/"));
  });

  it("renders chapter details and pages", () => {
    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    expect(
      screen.getByRole("heading", { name: "Chapter 1" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Romance Dawn")).toBeInTheDocument();
    expect(
      screen.getByText("One Piece", { selector: "dd" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Page 1")).toBeInTheDocument();
  });

  it("clicks page thumbnail to open in reader", () => {
    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const thumbnail = screen.getByAltText("Page 1");
    fireEvent.click(thumbnail);

    expect(mockOnSelectPage).toHaveBeenCalledWith(mockPages[0]);
    expect(mockNavigate).toHaveBeenCalledWith(
      "/chapters/c1/romance-dawn/reader/1",
    );
  });

  it("opens edit chapter name modal and saves updates", async () => {
    mockSafeFetch.mockResolvedValueOnce({
      ok: true,
      json: () =>
        Promise.resolve({ ...mockChapter, title: "Romance Dawn Updated" }),
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const editBtn = screen.getByTitle("Edit Chapter Name & Number");
    fireEvent.click(editBtn);

    expect(
      screen.getByRole("heading", { name: "Edit Chapter" }),
    ).toBeInTheDocument();

    const titleInput = screen.getByDisplayValue("Romance Dawn");
    fireEvent.change(titleInput, { target: { value: "Romance Dawn Updated" } });

    const saveBtn = screen.getByRole("button", { name: "Update Chapter" });
    fireEvent.click(saveBtn);

    await waitFor(() => {
      expect(mockSafeFetch).toHaveBeenCalledWith("/api/series/chapters/c1", {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer token123`,
        },
        body: JSON.stringify({
          chapterNumber: 1,
          title: "Romance Dawn Updated",
          useContextMemory: true,
          ocrProvider: null,
          ocrModel: null,
          tlProvider: null,
          tlModel: null,
          qaProvider: null,
          qaLlmModel: null,
          qaVlmModel: null,
          qaMode: null,
          routingStrategy: null,
          cleanupMode: null,
          ocrMergeThreshold: null,
          ocrTextAngle: null,
          cleanupHaloGrow: null,
          useFallbackModels: null,
          tlRefusalFallbackModels: null,
          fallbackModels: {},
        }),
      });
      expect(mockSetSelectedChapter).toHaveBeenCalled();
    });
  });

  it("handles deleting a page", async () => {
    mockSafeFetch.mockResolvedValueOnce({ ok: true });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const deleteBtn = screen.getByTitle("Delete page");
    fireEvent.click(deleteBtn);

    const confirmBtns = screen.getAllByRole("button", { name: "Delete Page" });
    const confirmBtn = confirmBtns[confirmBtns.length - 1];
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(mockSafeFetch).toHaveBeenCalledWith(
        "/api/pages/p1",
        expect.objectContaining({
          method: "DELETE",
        }),
      );
      expect(mockSetPages).toHaveBeenCalled();
    });
  });

  it("handles exporting chapter zip", async () => {
    mockSafeFetch.mockResolvedValueOnce({
      ok: true,
      headers: {
        get: () => "application/zip",
      },
      blob: () =>
        Promise.resolve(new Blob(["dummy"], { type: "application/zip" })),
    });

    global.URL.createObjectURL = vi.fn(() => "blob:http://localhost/dummy");
    global.URL.revokeObjectURL = vi.fn();

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const exportBtn = screen.getByRole("button", {
      name: "Export chapter (ZIP)",
    });
    fireEvent.click(exportBtn);

    await waitFor(() => {
      expect(mockSafeFetch).toHaveBeenCalledWith(
        "/api/series/chapters/c1/export?format=zip",
        expect.any(Object),
      );
      expect(global.URL.createObjectURL).toHaveBeenCalled();
    });
  });

  it("handles moving a page left and right", async () => {
    mockSafeFetch.mockResolvedValue({ ok: true });

    const twoPages = [
      { ...mockPages[0], id: "p1", pageNumber: 1 },
      { ...mockPages[0], id: "p2", pageNumber: 2 },
    ];

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={twoPages}
        setPages={mockSetPages}
        // Must match the pages actually supplied: a chapter cannot have fewer pages in
        // total than are loaded from it, and claiming otherwise hid the reorder bound.
        pagesTotalCount={twoPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const moveRightBtns = screen.getAllByTitle("Move page right");
    // Click move right on the first page
    fireEvent.click(moveRightBtns[0]);

    await waitFor(() => {
      expect(mockSetPages).toHaveBeenCalled();
      expect(mockSafeFetch).toHaveBeenCalledWith(
        "/api/chapters/c1/pages/reorder",
        expect.objectContaining({
          method: "PUT",
          body: JSON.stringify(["p2", "p1"]),
        }),
      );
    });
  });

  it("handles project import", async () => {
    mockSafeFetch.mockResolvedValueOnce({ ok: true }); // for import
    mockSafeFetch.mockResolvedValueOnce({
      ok: true,
      json: () => Promise.resolve([]),
    }); // for pages refresh

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );
    const projInput = document.querySelector(
      "#project-import-upload",
    ) as HTMLInputElement;
    const file = new File(["1"], "proj.zip", { type: "application/zip" });
    fireEvent.change(projInput, { target: { files: [file] } });

    await waitFor(() => {
      expect(mockSafeFetch).toHaveBeenCalledWith(
        "/api/chapters/c1/import-project",
        expect.objectContaining({ method: "POST" }),
      );
    });
  });

  it("asks for a project export from its own button", async () => {
    mockSafeFetch.mockResolvedValueOnce({
      ok: true,
      status: 202,
      headers: { get: () => "application/json" },
      json: () => Promise.resolve({ message: "started" }),
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Export project (ZIP)" }),
    );

    await waitFor(() => {
      expect(mockSafeFetch).toHaveBeenCalledWith(
        "/api/series/chapters/c1/export?format=project",
        expect.any(Object),
      );
    });
  });

  it("imports several page projects in page order and stops at a failure", async () => {
    const sent: string[] = [];
    mockSafeFetch.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/api/chapters/c1/import-project") {
        const file = (init?.body as FormData).get("file") as File;
        sent.push(file.name);
        if (file.name === "page-010.zip") {
          return Promise.resolve({
            ok: false,
            json: () => Promise.resolve({ message: "bad archive" }),
          });
        }
      }
      return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );
    const projInput = document.querySelector(
      "#project-import-upload",
    ) as HTMLInputElement;
    const files = [
      "page-010.zip",
      "page-002.zip",
      "page-011.zip",
      "page-001.zip",
    ].map((name) => new File(["1"], name, { type: "application/zip" }));
    fireEvent.change(projInput, { target: { files } });

    await waitFor(() => {
      expect(sent).toEqual(["page-001.zip", "page-002.zip", "page-010.zip"]);
      expect(mockRefreshPages).toHaveBeenCalled();
    });
  });

  it("handles uploading multiple pages with progress", async () => {
    interface MockXHR {
      open: ReturnType<typeof vi.fn>;
      send: ReturnType<typeof vi.fn>;
      setRequestHeader: ReturnType<typeof vi.fn>;
      status: number;
      onload: (() => void) | null;
      upload: { onprogress: ((e: ProgressEvent) => void) | null };
    }

    const sendMock = vi.fn(function (this: MockXHR) {
      if (this.upload && this.upload.onprogress) {
        this.upload.onprogress({
          lengthComputable: true,
          loaded: 50,
          total: 100,
        } as ProgressEvent);
      }
      this.status = 200;
      if (this.onload) this.onload();
    });

    const XHRMock = vi.fn().mockImplementation(function (this: MockXHR) {
      this.open = vi.fn();
      this.send = sendMock;
      this.setRequestHeader = vi.fn();
      Object.defineProperty(this, "upload", {
        value: { onprogress: null },
        writable: true,
      });
      this.status = 200;
      this.onload = null;
    });

    vi.stubGlobal("XMLHttpRequest", XHRMock);

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const fileInput = document.querySelector(
      "#file-upload",
    ) as HTMLInputElement;
    const files = [
      new File(["1"], "page1.jpg", { type: "image/jpeg" }),
    ] as unknown as FileList;
    files.item = (i: number) => files[i];

    fireEvent.change(fileInput, { target: { files } });

    // Check that xhr.send was called
    await waitFor(() => {
      expect(sendMock).toHaveBeenCalled();
    });

    // Wait for pages refresh
    await waitFor(() => {
      expect(mockRefreshPages).toHaveBeenCalled();
    });
  });

  it("does not show an upload-success toast for a chapter the user has navigated away from", async () => {
    // Staleness protection for the *data* now lives inside usePaginatedResource's own
    // generation guard (see its test file) — ChapterGallery no longer receives page data
    // directly from the refresh, it just calls the `refreshPages` prop. What ChapterGallery
    // itself still guards, via `selectedChapterIdRef`, is not surfacing an upload-result
    // toast for a chapter that's no longer on screen by the time the refresh lands.
    interface MockXHR {
      open: ReturnType<typeof vi.fn>;
      send: ReturnType<typeof vi.fn>;
      setRequestHeader: ReturnType<typeof vi.fn>;
      status: number;
      onload: (() => void) | null;
      upload: { onprogress: ((e: ProgressEvent) => void) | null };
    }

    const sendMock = vi.fn(function (this: MockXHR) {
      this.status = 200;
      if (this.onload) this.onload();
    });
    const XHRMock = vi.fn().mockImplementation(function (this: MockXHR) {
      this.open = vi.fn();
      this.send = sendMock;
      this.setRequestHeader = vi.fn();
      Object.defineProperty(this, "upload", {
        value: { onprogress: null },
        writable: true,
      });
      this.status = 200;
      this.onload = null;
    });
    vi.stubGlobal("XMLHttpRequest", XHRMock);

    // Hold the c1 page refresh open so the chapter can change while it is in flight.
    let landRefresh: () => void = () => {};
    const refreshInFlight = new Promise<void>((r) => {
      landRefresh = r;
    });
    mockRefreshPages.mockImplementationOnce(() => refreshInFlight);

    const props = {
      mode: "dark" as const,
      user: mockUser,
      selectedSeries: mockSeries,
      setSelectedChapter: mockSetSelectedChapter,
      pages: mockPages,
      setPages: mockSetPages,
      onSelectPage: mockOnSelectPage,
      isLoadingDetails: false,
      pagesTotalCount: mockPages.length,
      hasMorePages: false,
      isLoadingMorePages: false,
      onLoadMorePages: mockOnLoadMorePages,
      refreshPages: mockRefreshPages,
      sortAsc: true,
      onToggleSort: mockOnToggleSort,
    };

    const { rerender } = render(
      <ChapterGallery
        {...props}
        selectedChapter={mockChapter}
      />,
    );

    const fileInput = document.querySelector(
      "#file-upload",
    ) as HTMLInputElement;
    const files = [
      new File(["1"], "page1.jpg", { type: "image/jpeg" }),
    ] as unknown as FileList;
    files.item = (i: number) => files[i];
    fireEvent.change(fileInput, { target: { files } });

    await waitFor(() => {
      expect(sendMock).toHaveBeenCalled();
    });

    // User moves to another chapter while the refresh is still outstanding.
    const otherChapter = { ...mockChapter, id: "c2", chapterNumber: 2 };
    rerender(
      <ChapterGallery
        {...props}
        selectedChapter={otherChapter}
      />,
    );

    mockShowToast.mockClear();
    landRefresh();
    await refreshInFlight;
    rerender(
      <ChapterGallery
        {...props}
        selectedChapter={otherChapter}
      />,
    );

    await waitFor(() => {
      expect(mockRefreshPages).toHaveBeenCalled();
    });
    // c1's "upload succeeded" toast must not surface once the user is viewing c2.
    expect(mockShowToast).not.toHaveBeenCalledWith(
      expect.stringContaining("Successfully uploaded"),
      "success",
    );
  });

  // Pages arrive 25 at a time, so on any chapter longer than one batch `pages.length` is the
  // size of the loaded prefix, not the chapter. Numbering an upload from it restarts inside
  // the chapter and collides with pages that already exist.
  it("numbers an upload from the chapter's total, not the loaded prefix", async () => {
    interface MockXHR {
      open: ReturnType<typeof vi.fn>;
      send: ReturnType<typeof vi.fn>;
      setRequestHeader: ReturnType<typeof vi.fn>;
      status: number;
      onload: (() => void) | null;
      upload: { onprogress: ((e: ProgressEvent) => void) | null };
    }

    const sentBodies: FormData[] = [];
    const sendMock = vi.fn(function (this: MockXHR, body: FormData) {
      sentBodies.push(body);
      this.status = 200;
      if (this.onload) this.onload();
    });

    const XHRMock = vi.fn().mockImplementation(function (this: MockXHR) {
      this.open = vi.fn();
      this.send = sendMock;
      this.setRequestHeader = vi.fn();
      Object.defineProperty(this, "upload", {
        value: { onprogress: null },
        writable: true,
      });
      this.status = 200;
      this.onload = null;
    });
    vi.stubGlobal("XMLHttpRequest", XHRMock);

    // One page loaded out of a 100-page chapter.
    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={100}
        hasMorePages={true}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const fileInput = document.querySelector(
      "#file-upload",
    ) as HTMLInputElement;
    const files = [
      new File(["1"], "page101.jpg", { type: "image/jpeg" }),
    ] as unknown as FileList;
    files.item = (i: number) => files[i];
    fireEvent.change(fileInput, { target: { files } });

    await waitFor(() => expect(sendMock).toHaveBeenCalled());

    // Numbering from the single loaded page would ask for page 2, which already exists.
    expect(sentBodies[0].get("pageNumber")).toBe("101");
  });

  // The reorder endpoint rejects anything that is not the chapter's complete page list, so
  // sending the loaded prefix made every move on a long chapter fail and snap back.
  it("reorders against the chapter's full page list, not the loaded prefix", async () => {
    const loaded = [1, 2].map((n) => ({
      ...mockPages[0],
      id: `p${n}`,
      pageNumber: n,
    }));
    const all = [1, 2, 3, 4].map((n) => ({
      ...mockPages[0],
      id: `p${n}`,
      pageNumber: n,
    }));

    let reorderBody: string[] | null = null;
    mockSafeFetch.mockImplementation((url: string, init?: RequestInit) => {
      if (url.includes("/pages/reorder")) {
        reorderBody = JSON.parse(String(init?.body)) as string[];
        return Promise.resolve({ ok: true, json: async () => ({}) });
      }
      if (url.includes("/pages?page=0&size=4")) {
        return Promise.resolve({
          ok: true,
          json: async () => ({ content: all }),
        });
      }
      return Promise.resolve({ ok: true, json: async () => ({}) });
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={loaded}
        setPages={mockSetPages}
        pagesTotalCount={4}
        hasMorePages={true}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    fireEvent.click(screen.getAllByLabelText("Move page right")[0]);

    await waitFor(() => expect(reorderBody).not.toBeNull());
    // All four ids, with the first two swapped — not the two that happened to be loaded.
    expect(reorderBody).toEqual(["p2", "p1", "p3", "p4"]);
  });

  // Descending, the grid runs 4-3-2-1 while page numbers and the reorder payload still run
  // 1-2-3-4. Renumbering the displayed order directly would PUT the chapter back to front.
  it("sends the reorder in page-number order when the grid is sorted descending", async () => {
    const descending = [4, 3, 2, 1].map((n) => ({
      ...mockPages[0],
      id: `p${n}`,
      pageNumber: n,
    }));

    let reorderBody: string[] | null = null;
    mockSafeFetch.mockImplementation((url: string, init?: RequestInit) => {
      if (url.includes("/pages/reorder")) {
        reorderBody = JSON.parse(String(init?.body)) as string[];
        return Promise.resolve({ ok: true, json: async () => ({}) });
      }
      return Promise.resolve({ ok: true, json: async () => ({}) });
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={descending}
        setPages={mockSetPages}
        pagesTotalCount={4}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={false}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    // Moving the leftmost tile (page 4) right swaps it with page 3 in the display, which in
    // page-number order means 1, 2, 4, 3.
    fireEvent.click(screen.getAllByLabelText("Move page right")[0]);

    await waitFor(() => expect(reorderBody).not.toBeNull());
    expect(reorderBody).toEqual(["p1", "p2", "p4", "p3"]);
  });

  it("handles edit chapter failure", async () => {
    mockSafeFetch.mockResolvedValueOnce({
      ok: false,
      text: () => Promise.resolve("Validation error"),
    });

    render(
      <ChapterGallery
        mode="dark"
        user={mockUser}
        selectedSeries={mockSeries}
        selectedChapter={mockChapter}
        setSelectedChapter={mockSetSelectedChapter}
        pages={mockPages}
        setPages={mockSetPages}
        pagesTotalCount={mockPages.length}
        hasMorePages={false}
        isLoadingMorePages={false}
        onLoadMorePages={mockOnLoadMorePages}
        refreshPages={mockRefreshPages}
        sortAsc={true}
        onToggleSort={mockOnToggleSort}
        onSelectPage={mockOnSelectPage}
        isLoadingDetails={false}
      />,
    );

    const editBtn = screen.getByTitle("Edit Chapter Name & Number");
    fireEvent.click(editBtn);

    const titleInput = screen.getByDisplayValue("Romance Dawn");
    fireEvent.change(titleInput, { target: { value: "Romance Dawn Failed" } });

    const saveBtn = screen.getByRole("button", { name: "Update Chapter" });
    fireEvent.click(saveBtn);

    await waitFor(() => {
      expect(mockShowToast).toHaveBeenCalledWith("Validation error", "error");
    });
  });
});
