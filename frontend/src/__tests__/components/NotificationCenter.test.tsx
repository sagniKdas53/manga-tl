import React from "react";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  act,
} from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { NotificationCenter } from "../../components/NotificationCenter";
import { useNotifications } from "../../components/useNotifications";
import { useColorMode } from "../../hooks/useColorMode";
import { safeFetch } from "../../utils";
import { announceReviewChange } from "../../utils/reviewEvents";

vi.mock("../../components/useNotifications", () => ({
  useNotifications: vi.fn(),
}));
vi.mock("../../hooks/useColorMode", () => ({
  useColorMode: vi.fn(),
}));
vi.mock("../../utils", () => ({
  safeFetch: vi.fn(),
}));

const mockShowToast = vi.fn();
vi.mock("../../components/ToastContext", () => ({
  useToast: () => ({
    showToast: mockShowToast,
  }),
}));

describe("NotificationCenter", () => {
  const mockMarkAsRead = vi.fn();
  const mockMarkAllAsRead = vi.fn();
  const mockClearAll = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    (useColorMode as import("vitest").Mock).mockReturnValue({
      mode: "dark",
    });
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications: [],
      unreadCount: 0,
      markAsRead: mockMarkAsRead,
      markAllAsRead: mockMarkAllAsRead,
      clearAll: mockClearAll,
    });
  });

  it("renders with 0 unread notifications", () => {
    render(
      <NotificationCenter
        forceOpen={false}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByTitle("Notifications")).toBeInTheDocument();
  });

  it("shows notifications when opened", () => {
    const notifications = [
      {
        id: "1",
        type: "INFO",
        title: "Test Notification",
        message: "Test Msg",
        read: false,
        timestamp: Date.now(),
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 1,
      markAsRead: mockMarkAsRead,
      markAllAsRead: mockMarkAllAsRead,
      clearAll: mockClearAll,
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByText("Test Notification")).toBeInTheDocument();
    expect(screen.getByText("Test Msg")).toBeInTheDocument();
  });

  it("can clear all notifications", async () => {
    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByLabelText("Clear All"));
    expect(screen.getByText("Clear All Notifications")).toBeInTheDocument();

    fireEvent.click(screen.getByText("Confirm"));
    await waitFor(() => {
      expect(mockClearAll).toHaveBeenCalled();
    });
  });

  it("renders complex notifications and handles download", async () => {
    // Mock user in localStorage
    localStorage.setItem("manga_user", JSON.stringify({ token: "test_token" }));

    // Mock URL methods
    global.URL.createObjectURL = vi.fn();
    global.URL.revokeObjectURL = vi.fn();

    const mockBlob = new Blob(["test"]);
    (safeFetch as import("vitest").Mock).mockResolvedValueOnce({
      ok: true,
      blob: () => Promise.resolve(mockBlob),
    });

    const notifications = [
      {
        id: "2",
        type: "EXPORT_SUCCESS",
        title: "Export Done",
        message: "Your export is ready",
        read: true,
        timestamp: Date.now(),
        context: {
          seriesTitle: "Naruto",
          chapterNumber: "123",
          pageNumber: 5,
          exportId: "exp-123",
        },
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 0,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByText("Naruto › Ch.123 › Page 5")).toBeInTheDocument();

    const downloadBtn = screen.getByText("Download ZIP");
    fireEvent.click(downloadBtn);

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/series/chapters/exports/exp-123/download",
        expect.any(Object),
      );
      expect(global.URL.createObjectURL).toHaveBeenCalled();
    });
  });

  it("marks notification as read when row is clicked", async () => {
    const mockMarkAsRead = vi.fn();
    const notifications = [
      {
        id: "1",
        type: "INFO",
        title: "Read Me",
        message: "Msg",
        read: false,
        timestamp: Date.now(),
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 1,
      markAsRead: mockMarkAsRead,
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const row = screen.getByText("Read Me").closest("tr");
    expect(row).not.toBeNull();
    fireEvent.click(row!);
    expect(mockMarkAsRead).toHaveBeenCalledWith("1");
  });

  it("dismisses notification", async () => {
    const mockDismiss = vi.fn();
    const notifications = [
      {
        id: "1",
        type: "INFO",
        title: "Dismiss Me",
        message: "Msg",
        read: false,
        timestamp: Date.now(),
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 1,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: mockDismiss,
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const dismissBtn = screen.getByLabelText("Dismiss");
    fireEvent.click(dismissBtn);
    expect(mockDismiss).toHaveBeenCalledWith("1");
  });

  it("handles download when token is null and no stored user", async () => {
    const notifications = [
      {
        id: "3",
        type: "EXPORT_SUCCESS",
        title: "Export",
        message: "Ready",
        read: true,
        timestamp: Date.now(),
        context: { seriesTitle: "S", chapterNumber: "1", exportId: "exp-1" },
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 0,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
    });

    localStorage.removeItem("manga_user");

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
        token={null}
      />,
    );

    fireEvent.click(screen.getByText("Download ZIP"));
    await waitFor(() => {
      expect(mockShowToast).toHaveBeenCalledWith(
        "You're signed out — please log in again to download.",
        "error",
      );
    });
  });

  it("handles download when stored user has invalid JSON", async () => {
    const notifications = [
      {
        id: "4",
        type: "EXPORT_SUCCESS",
        title: "Export",
        message: "Ready",
        read: true,
        timestamp: Date.now(),
        context: { seriesTitle: "S", chapterNumber: "1", exportId: "exp-1" },
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 0,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
    });

    localStorage.setItem("manga_user", "not-json");

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
        token={null}
      />,
    );

    fireEvent.click(screen.getByText("Download ZIP"));
    await waitFor(() => {
      expect(mockShowToast).toHaveBeenCalledWith(
        "Couldn't read your session — please log in again.",
        "error",
      );
    });
  });

  it("handles 404 on download", async () => {
    (safeFetch as import("vitest").Mock).mockResolvedValueOnce({
      ok: false,
      status: 404,
    });
    localStorage.setItem("manga_user", JSON.stringify({ token: "test" }));

    const notifications = [
      {
        id: "5",
        type: "EXPORT_SUCCESS",
        title: "Export",
        message: "Ready",
        read: true,
        timestamp: Date.now(),
        context: { seriesTitle: "S", chapterNumber: "1", exportId: "exp-1" },
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 0,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByText("Download ZIP"));
    await waitFor(() => {
      expect(mockShowToast).toHaveBeenCalledWith(
        "This export has expired or was already cleaned up.",
        "error",
      );
    });
  });

  it("handles download network error", async () => {
    (safeFetch as import("vitest").Mock).mockRejectedValueOnce(
      new Error("Network Error"),
    );
    const consoleSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    localStorage.setItem("manga_user", JSON.stringify({ token: "test" }));

    const notifications = [
      {
        id: "6",
        type: "EXPORT_SUCCESS",
        title: "Export",
        message: "Ready",
        read: true,
        timestamp: Date.now(),
        context: { seriesTitle: "S", chapterNumber: "1", exportId: "exp-1" },
      },
    ];
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: 0,
      markAsRead: vi.fn(),
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
    });

    render(
      <NotificationCenter
        forceOpen={true}
        onRequestOpen={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByText("Download ZIP"));
    await waitFor(() => {
      expect(consoleSpy).toHaveBeenCalled();
      expect(mockShowToast).toHaveBeenCalledWith(
        "Error downloading export",
        "error",
      );
    });
    consoleSpy.mockRestore();
  });
});

describe("NotificationCenter: activity links and Needs review (#421)", () => {
  const reviewPage = (over: Record<string, unknown> = {}) => ({
    pageId: "page-1",
    pageNumber: 5,
    chapterId: "ch-1",
    chapterNumber: 2,
    chapterTitle: null,
    seriesId: "s-1",
    seriesTitle: "A Series",
    openRegions: 3,
    ...over,
  });
  type Emit = (event: { type: string; data: string }) => void;
  let emit: Emit | null = null;
  const mockMarkAsRead = vi.fn();

  const withNotifications = (notifications: unknown[] = []) =>
    (useNotifications as import("vitest").Mock).mockReturnValue({
      notifications,
      unreadCount: notifications.length,
      markAsRead: mockMarkAsRead,
      markAllAsRead: vi.fn(),
      clearAll: vi.fn(),
      dismissNotification: vi.fn(),
      subscribe: vi.fn((cb: Emit) => {
        emit = cb;
        return () => {};
      }),
    });

  const reviewResponse = (pages: unknown) =>
    Promise.resolve({ ok: true, json: async () => ({ reviewPages: pages }) });

  const Wrapper = ({
    onOpenPage,
    canRedo = false,
  }: {
    onOpenPage?: (p: string) => void;
    canRedo?: boolean;
  }) => {
    const [open, setOpen] = React.useState(false);
    return (
      <NotificationCenter
        token="t"
        forceOpen={open}
        onRequestOpen={() => setOpen(true)}
        onClose={() => setOpen(false)}
        onOpenPage={onOpenPage}
        canRedo={canRedo}
      />
    );
  };
  const openReviewTab = async () => {
    fireEvent.click(screen.getByTitle("Notifications"));
    fireEvent.click(await screen.findByRole("tab", { name: /^Needs review/ }));
  };

  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    emit = null;
    (useColorMode as import("vitest").Mock).mockReturnValue({ mode: "dark" });
    withNotifications();
  });

  it("opens the page a finished or failed notification names", async () => {
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse([]),
    );
    withNotifications([
      {
        id: "ok",
        type: "SUCCESS",
        title: "Page Processing Complete",
        message: "Done",
        read: false,
        timestamp: Date.now(),
        context: { chapterId: "ch-9", pageNumber: "14", pageId: "p-14" },
      },
      {
        id: "bad",
        type: "ERROR",
        title: "QA Failed",
        message: "Broke",
        read: false,
        timestamp: Date.now(),
        context: { chapterId: "ch-9", pageNumber: "15" },
      },
      {
        id: "old",
        type: "INFO",
        title: "No page here",
        message: "An older notification without IDs",
        read: false,
        timestamp: Date.now(),
        context: { seriesTitle: "S", pageNumber: "3" },
      },
    ]);
    const onOpenPage = vi.fn();
    render(<Wrapper onOpenPage={onOpenPage} />);
    fireEvent.click(screen.getByTitle("Notifications"));

    const links = screen.getAllByRole("button", { name: /in Reader$/ });
    expect(links).toHaveLength(2);
    fireEvent.click(screen.getByLabelText("Open page 15 in Reader"));
    expect(onOpenPage).toHaveBeenCalledWith("/chapters/ch-9/reader/15");
    expect(mockMarkAsRead).toHaveBeenCalledWith("bad");
  });

  it("lists review pages in their own tab, counts them on the bell, and opens them", async () => {
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse([
        reviewPage(),
        reviewPage({ pageId: "page-2", pageNumber: 9, openRegions: 1 }),
      ]),
    );
    const onOpenPage = vi.fn();
    render(<Wrapper onOpenPage={onOpenPage} />);
    // Loaded at sign-in, so the bell counts them before the drawer opens.
    await waitFor(() =>
      expect(screen.getByTitle("Notifications")).toHaveTextContent("2"),
    );
    expect(safeFetch).toHaveBeenCalledWith(
      "/api/jobs/review-pages",
      expect.objectContaining({ headers: { Authorization: "Bearer t" } }),
    );
    await openReviewTab();
    expect(
      screen.getByRole("tab", { name: "Needs review 2" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Page 5 needs review")).toBeVisible();
    expect(screen.getByText("3 regions to review")).toBeVisible();
    expect(screen.getByText("Page 9 needs review")).toBeVisible();
    expect(screen.getByText("1 region to review")).toBeVisible();
    expect(screen.getByText("A Series › Ch.2 › Page 5")).toBeVisible();
    // A viewer gets no redo buttons.
    expect(screen.queryByText("Redo TL")).toBeNull();
    fireEvent.click(screen.getAllByText("Open in Reader")[0]);
    expect(onOpenPage).toHaveBeenCalledWith("/chapters/ch-1/reader/5");
    // Opening a page reads its row: it leaves the bell's count.
    expect(screen.getByRole("tab", { name: "Needs review 1" })).toBeVisible();
  });

  it("marks review rows read, off the bell, until a page gets a region it did not have", async () => {
    let pages = [
      reviewPage({
        regions: [
          { id: "r1", bubbleReadingOrder: 1, kind: "qa" },
          { id: "r2", bubbleReadingOrder: 2, kind: "declined" },
        ],
        openRegions: 2,
      }),
    ];
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse(pages),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(
      await screen.findByText(
        "2 regions to review: 1 QA flagged, 1 declined by the model",
      ),
    ).toBeVisible();
    fireEvent.click(screen.getByText("Page 5 needs review"));
    expect(screen.getByRole("tab", { name: "Needs review 0" })).toBeVisible();
    expect(
      screen.getByTitle("Notifications").querySelector(".MuiBadge-invisible"),
    ).not.toBeNull();

    // One region settled: still read.
    pages = [
      reviewPage({
        regions: [{ id: "r2", bubbleReadingOrder: 2, kind: "declined" }],
        openRegions: 1,
      }),
    ];
    act(() => announceReviewChange());
    expect(
      await screen.findByText(
        "1 region to review: 1 declined by the model",
        {},
        { timeout: 4000 },
      ),
    ).toBeVisible();
    expect(screen.getByRole("tab", { name: "Needs review 0" })).toBeVisible();

    // New review work on the page: unread again.
    pages = [
      reviewPage({
        regions: [
          { id: "r2", bubbleReadingOrder: 2, kind: "declined" },
          { id: "r3", bubbleReadingOrder: 3, kind: "failed" },
        ],
        openRegions: 2,
      }),
    ];
    act(() => announceReviewChange());
    await waitFor(
      () =>
        expect(
          screen.getByRole("tab", { name: "Needs review 1" }),
        ).toBeVisible(),
      { timeout: 4000 },
    );
  });

  it("clears review rows from the list only, warns before clearing all, and shows them again", async () => {
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse([
        reviewPage({ regions: [{ id: "r1", kind: "qa" }], openRegions: 1 }),
        reviewPage({
          pageId: "page-2",
          pageNumber: 9,
          regions: [{ id: "r9", kind: "failed" }],
          openRegions: 1,
        }),
      ]),
    );
    render(<Wrapper />);
    await openReviewTab();
    await screen.findByText("Page 9 needs review");

    fireEvent.click(
      screen.getByLabelText("Clear page 9 of A Series · Ch. 2 from this list"),
    );
    expect(screen.queryByText("Page 9 needs review")).toBeNull();
    expect(screen.getByText(/1 cleared page still needs review/)).toBeVisible();
    expect(screen.getByRole("tab", { name: "Needs review 1" })).toBeVisible();

    fireEvent.click(screen.getByLabelText("Clear All"));
    expect(screen.getByText("Clear Needs Review")).toBeVisible();
    expect(screen.getByText(/Their regions stay unresolved/)).toBeVisible();
    fireEvent.click(screen.getByText("Confirm"));
    await waitFor(() =>
      expect(screen.queryByText("Page 5 needs review")).toBeNull(),
    );
    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "Needs review 0" })).toBeVisible(),
    );
    expect(screen.getByText(/2 cleared pages still need review/)).toBeVisible();
    // Nothing was sent to the server: the regions are still open.
    expect(
      (safeFetch as import("vitest").Mock).mock.calls.every(
        ([url]) => url === "/api/jobs/review-pages",
      ),
    ).toBe(true);

    fireEvent.click(screen.getByText("Show again"));
    expect(screen.getByText("Page 5 needs review")).toBeVisible();
    expect(screen.getByText("Page 9 needs review")).toBeVisible();
  });

  it("queues the Reader's redo for each open region a redo can help", async () => {
    (safeFetch as import("vitest").Mock).mockImplementation((url: string) =>
      url === "/api/jobs/review-pages"
        ? reviewResponse([
            reviewPage({
              regions: [
                { id: "r1", kind: "qa" },
                { id: "r2", kind: "cleanup" },
                { id: "r3", kind: "declined" },
              ],
            }),
          ])
        : Promise.resolve({ ok: true, json: async () => ({ jobId: "j" }) }),
    );
    render(<Wrapper canRedo />);
    await openReviewTab();
    fireEvent.click(
      await screen.findByLabelText("Redo TL for page 5 of A Series · Ch. 2"),
    );
    await waitFor(() =>
      expect(mockShowToast).toHaveBeenCalledWith(
        "Redoing translation for 2 regions on page 5.",
        "success",
      ),
    );
    const redos = (safeFetch as import("vitest").Mock).mock.calls.filter(
      ([url]) => url !== "/api/jobs/review-pages",
    );
    expect(redos.map(([url]) => url)).toEqual([
      "/api/ocr-regions/r1/redo?type=translation",
      "/api/ocr-regions/r3/redo?type=translation",
    ]);
    expect(redos[0][1]).toEqual({
      method: "POST",
      headers: { Authorization: "Bearer t" },
    });

    fireEvent.click(
      screen.getByLabelText("Redo OCR for page 5 of A Series · Ch. 2"),
    );
    await waitFor(() =>
      expect(mockShowToast).toHaveBeenCalledWith(
        "Redoing OCR for 2 regions on page 5.",
        "success",
      ),
    );
  });

  it("says when nothing needs review", async () => {
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse([]),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(await screen.findByText("Nothing needs review.")).toBeVisible();
  });

  it("says the review list is unavailable when the first load fails, and retries", async () => {
    let failing = true;
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      failing
        ? Promise.reject(new Error("offline"))
        : reviewResponse([reviewPage()]),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(
      await screen.findByText(/The review list could not be loaded\./),
    ).toBeVisible();
    expect(screen.queryByText("Nothing needs review.")).toBeNull();
    failing = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText(/3 regions to review/)).toBeVisible();
  });

  it.each([
    [
      "an HTTP error",
      () => Promise.resolve({ ok: false, json: async () => ({}) }),
    ],
    ["a network error", () => Promise.reject(new Error("offline"))],
  ])("keeps the last pages and says so after %s", async (_, fail) => {
    let failing = false;
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      failing ? fail() : reviewResponse([reviewPage()]),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(await screen.findByText(/3 regions to review/)).toBeVisible();

    // A redo finishing asks for the list again, and that request fails.
    failing = true;
    act(() => {
      emit!({
        type: "job_update",
        data: JSON.stringify({
          id: "j9",
          type: "region-redo-tl",
          imageId: "img-9",
          status: "COMPLETED",
        }),
      });
    });
    await waitFor(
      () =>
        expect(
          screen.getByText(/could not be loaded; showing the last one/),
        ).toBeVisible(),
      { timeout: 4000 },
    );
    expect(screen.getByText(/3 regions to review/)).toBeVisible();
  });

  it("refetches once for a burst of review edits from other tabs, and drops settled pages", async () => {
    let pages = [reviewPage()];
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse(pages),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(await screen.findByText(/3 regions to review/)).toBeVisible();

    pages = [];
    const before = (safeFetch as import("vitest").Mock).mock.calls.length;
    act(() => {
      emit!({
        type: "review_changed",
        data: JSON.stringify({ pageId: "page-1" }),
      });
      emit!({
        type: "review_changed",
        data: JSON.stringify({ pageId: "page-1" }),
      });
      // An OCR job finishing changes no review row.
      emit!({
        type: "job_update",
        data: JSON.stringify({ id: "j1", type: "ocr", status: "COMPLETED" }),
      });
    });
    await waitFor(
      () => expect(screen.getByText("Nothing needs review.")).toBeVisible(),
      { timeout: 4000 },
    );
    expect((safeFetch as import("vitest").Mock).mock.calls.length).toBe(
      before + 1,
    );
  });

  it("refetches after a review edit in this tab", async () => {
    let pages = [reviewPage()];
    (safeFetch as import("vitest").Mock).mockImplementation(() =>
      reviewResponse(pages),
    );
    render(<Wrapper />);
    await openReviewTab();
    expect(await screen.findByText(/3 regions to review/)).toBeVisible();
    pages = [];
    act(() => announceReviewChange());
    await waitFor(
      () => expect(screen.getByText("Nothing needs review.")).toBeVisible(),
      { timeout: 4000 },
    );
  });
});
