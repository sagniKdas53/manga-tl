import React from "react";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  act,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import { vi, describe, it, expect, beforeEach } from "vitest";
import type { Mock } from "vitest";
import { QueueManager } from "../../components/QueueManager";
import { safeFetch } from "../../utils";
import { useNotifications } from "../../components/useNotifications";
import { useColorMode } from "../../hooks/useColorMode";

vi.mock("../../utils", () => ({
  safeFetch: vi.fn(),
}));

vi.mock("../../components/useNotifications", () => ({
  useNotifications: vi.fn(),
}));

vi.mock("../../hooks/useColorMode", () => ({
  useColorMode: vi.fn(),
}));

vi.mock("../../components/ToastContext", () => ({
  useToast: () => ({
    showToast: vi.fn(),
  }),
}));

describe("QueueManager", () => {
  const mockToken = "test-token";

  const mockJobs = [
    {
      id: "job-1",
      type: "ocr",
      imageId: "img-1",
      status: "PENDING",
      payload: JSON.stringify({
        chapterNumber: 2,
        pageNumber: 3,
        chapterTitle: "The Beginning",
        seriesTitle: "My Manga",
        ocrProvider: "google",
        ocrModel: "gemini-3.5-flash",
      }),
      error: null,
      attempt: 1,
      maxAttempts: 3,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
    {
      id: "job-2",
      type: "translation",
      imageId: "img-2",
      status: "FAILED",
      payload: JSON.stringify({
        chapterNumber: 2,
        pageNumber: 4,
        tlProvider: "openai",
        tlModel: "gpt-4o",
      }),
      error: "API Limit Reached",
      attempt: 3,
      maxAttempts: 3,
      createdAt: new Date(Date.now() + 1000).toISOString(),
      updatedAt: new Date(Date.now() + 1000).toISOString(),
    },
  ];

  const QueueManagerWrapper = ({ token = mockToken }) => {
    const [open, setOpen] = React.useState(false);
    return (
      <QueueManager
        token={token}
        forceOpen={open}
        onRequestOpen={() => setOpen(true)}
        onClose={() => setOpen(false)}
      />
    );
  };

  beforeEach(() => {
    vi.clearAllMocks();
    (useColorMode as Mock).mockReturnValue({
      mode: "dark",
    });
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn(() => () => {}),
    });
  });

  it("renders closed state by default", () => {
    render(<QueueManagerWrapper />);
    const button = screen.getByTitle("Queue Manager");
    expect(button).toBeInTheDocument();
    expect(screen.queryByText("Queue Manager")).toBeNull();
  });

  it("fetches and displays jobs immediately and renders drawer content when opened", async () => {
    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return Promise.resolve({
          ok: true,
          json: async () => ({ isPaused: false, jobs: mockJobs }),
        });
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: Waiting for OCR" }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("listitem", { name: "Page 4: Failed at Translation" }),
      ).toBeInTheDocument();
    });

    // Queue-wide clears live in the drawer's menu, not as two icons on every open.
    fireEvent.click(screen.getByLabelText("Queue actions"));
    expect(
      screen.getByRole("menuitem", { name: "Clear waiting and failed jobs" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", {
        name: "Clear everything, including running jobs",
      }),
    ).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });

    expect(screen.getByText(/My Manga/i)).toBeInTheDocument();
    expect(screen.getByText(/The Beginning/i)).toBeInTheDocument();
    expect(screen.getByText(/Page 3/i)).toBeInTheDocument();

    // Only the actions a row can use are rendered: pause on the waiting job, retry on the
    // failed one, remove on both.
    expect(screen.getAllByLabelText("Pause")).toHaveLength(1);
    expect(screen.getAllByLabelText("Retry")).toHaveLength(1);
    expect(screen.getAllByLabelText("Delete")).toHaveLength(2);
  });

  it("puts a running job at the top of its chapter, above pending and failed (AUDIT-F20)", async () => {
    // The whole point of the issue: a job starting work must visibly move. Ranking PROCESSING at
    // 0 is not enough on its own — both call sites read the table with `|| 99`, which turns a
    // zero rank into the unknown-status fallback and sorts running jobs *below FAILED*.
    const inChapter = (pageNumber: number) =>
      JSON.stringify({
        chapterNumber: 7,
        pageNumber,
        chapterTitle: "Sorting",
        seriesTitle: "Rank Test",
      });
    const jobs = [
      {
        id: "rank-failed",
        type: "ocr",
        imageId: "img-rank-1",
        status: "FAILED",
        payload: inChapter(1),
        error: "boom",
        attempt: 3,
        maxAttempts: 3,
        createdAt: new Date(Date.now() - 3000).toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: "rank-pending",
        type: "ocr",
        imageId: "img-rank-2",
        status: "PENDING",
        payload: inChapter(2),
        error: null,
        attempt: 1,
        maxAttempts: 3,
        createdAt: new Date(Date.now() - 2000).toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: "rank-processing",
        type: "ocr",
        imageId: "img-rank-3",
        status: "PROCESSING",
        payload: inChapter(3),
        error: null,
        attempt: 1,
        maxAttempts: 3,
        createdAt: new Date(Date.now() - 1000).toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ];

    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return Promise.resolve({
          ok: true,
          json: async () => ({ isPaused: false, jobs }),
        });
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getByText(/Page 3/)).toBeInTheDocument();
    });

    // Read the rendered rows in document order, so this reflects the order sortJobs produced.
    const order = screen
      .getAllByRole("listitem")
      .map((row) => row.getAttribute("aria-label")?.split(":")[0]);
    expect(order).toEqual(["Page 3", "Page 2", "Page 1"]);
  });

  it("force kills/flushes the whole queue via /api/jobs/clear?force=true", async () => {
    (safeFetch as Mock).mockImplementation(
      (url: string, init?: RequestInit) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: mockJobs }),
          });
        }
        if (url === "/api/jobs/clear?force=true" && init?.method === "DELETE") {
          return Promise.resolve({ ok: true });
        }
        return Promise.reject(new Error("Unknown URL"));
      },
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getByLabelText("Queue actions")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByLabelText("Queue actions"));
    fireEvent.click(
      screen.getByRole("menuitem", {
        name: "Clear everything, including running jobs",
      }),
    );

    await waitFor(() => {
      expect(
        screen.getByText(
          /immediately clear all jobs, including those currently running/i,
        ),
      ).toBeInTheDocument();
    });

    fireEvent.click(screen.getByText("Confirm"));

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/jobs/clear?force=true",
        expect.objectContaining({ method: "DELETE" }),
      );
    });
  });

  it("toggles global queue status (pause/resume) with modal", async () => {
    (safeFetch as Mock).mockImplementation(
      (url: string, init?: RequestInit) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: [] }),
          });
        }
        if (url === "/api/jobs/pause" && init?.method === "POST") {
          return Promise.resolve({ ok: true });
        }
        return Promise.reject(new Error("Unknown URL"));
      },
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getByLabelText("Pause Queue")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByLabelText("Pause Queue"));

    await waitFor(() => {
      expect(
        screen.getByText(
          "Are you sure you want to pause the queue? All pending jobs will be paused.",
        ),
      ).toBeInTheDocument();
    });

    fireEvent.click(screen.getByText("Confirm"));

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/jobs/pause",
        expect.objectContaining({
          method: "POST",
        }),
      );
    });
  });

  it("handles cancelling a pending job", async () => {
    (safeFetch as Mock).mockImplementation(
      (url: string, init?: RequestInit) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: mockJobs }),
          });
        }
        if (url === "/api/jobs/job-1" && init?.method === "DELETE") {
          return Promise.resolve({ ok: true });
        }
        return Promise.reject(new Error("Unknown URL"));
      },
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getAllByLabelText("Delete").length).toBeGreaterThan(0);
    });

    fireEvent.click(screen.getAllByLabelText("Delete")[0]);

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/jobs/job-1",
        expect.objectContaining({
          method: "DELETE",
        }),
      );
    });
  });

  it("updates jobs based on SSE events without polling", async () => {
    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return Promise.resolve({
          ok: true,
          json: async () => ({ isPaused: false, jobs: mockJobs }),
        });
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    const { rerender } = render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: Waiting for OCR" }),
      ).toBeInTheDocument();
      expect(screen.getAllByLabelText("Pause")[0]).toBeInTheDocument();
    });

    const subscribeMock = (useNotifications as Mock).mock.results[0].value
      .subscribe;
    const callback = subscribeMock.mock.calls[0][0];

    callback({
      type: "job_update",
      data: JSON.stringify({
        jobId: "job-1",
        imageId: "img-1",
        status: "PROCESSING",
      }),
    });

    rerender(<QueueManagerWrapper />);

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: OCR" }),
      ).toBeInTheDocument();
    });
  });

  it("does not let a stale poll response overwrite a newer SSE status", async () => {
    // The poll is in flight; its payload predates the SSE event. `createdAt` is fixed for
    // a job's lifetime so it is identical in both — only `updatedAt` separates them, and
    // the poll's is older. Comparing createdAt alone accepted the stale one, and it won
    // simply by arriving last.
    const staleSnapshot = {
      ...mockJobs[0],
      status: "PENDING",
      updatedAt: new Date(Date.now() - 5000).toISOString(),
    };
    let landPoll: () => void = () => {};
    const pollInFlight = new Promise<void>((r) => {
      landPoll = r;
    });

    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return pollInFlight.then(() => ({
          ok: true,
          json: async () => ({ isPaused: false, jobs: [staleSnapshot] }),
        }));
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    const { rerender } = render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    const subscribeMock = (useNotifications as Mock).mock.results[0].value
      .subscribe;
    const callback = subscribeMock.mock.calls[0][0];

    // SSE arrives first with a fresher snapshot of the same job.
    callback({
      type: "job_update",
      data: JSON.stringify({
        ...mockJobs[0],
        jobId: "job-1",
        status: "PROCESSING",
        updatedAt: new Date().toISOString(),
      }),
    });
    rerender(<QueueManagerWrapper />);

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: OCR" }),
      ).toBeInTheDocument();
    });

    landPoll();
    await pollInFlight;
    rerender(<QueueManagerWrapper />);

    // Must not roll back. Asserting the positive rather than only the absence — a bare
    // queryByText(...).toBeNull() inside waitFor passes on the first tick and can never
    // fail, which is AUDIT-F8 in the Reader tests.
    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: OCR" }),
      ).toBeInTheDocument();
    });
    expect(
      screen.queryByRole("listitem", { name: "Page 3: Waiting for OCR" }),
    ).toBeNull();
  });

  it("still applies a poll response that is fresher than what is held", async () => {
    // The guard must not wedge the 30s poll shut: same job, newer updatedAt, applies.
    const fresherSnapshot = {
      ...mockJobs[0],
      status: "FAILED",
      error: "API Limit Reached",
      updatedAt: new Date(Date.now() + 5000).toISOString(),
    };
    let landPoll: () => void = () => {};
    const pollInFlight = new Promise<void>((r) => {
      landPoll = r;
    });

    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return pollInFlight.then(() => ({
          ok: true,
          json: async () => ({ isPaused: false, jobs: [fresherSnapshot] }),
        }));
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    const { rerender } = render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    const subscribeMock = (useNotifications as Mock).mock.results[0].value
      .subscribe;
    const callback = subscribeMock.mock.calls[0][0];

    callback({
      type: "job_update",
      data: JSON.stringify({
        ...mockJobs[0],
        jobId: "job-1",
        status: "PROCESSING",
        updatedAt: new Date().toISOString(),
      }),
    });
    rerender(<QueueManagerWrapper />);

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: OCR" }),
      ).toBeInTheDocument();
    });

    landPoll();
    await pollInFlight;
    rerender(<QueueManagerWrapper />);

    await waitFor(() => {
      expect(
        screen.getByRole("listitem", { name: "Page 3: Failed at OCR" }),
      ).toBeInTheDocument();
    });
  });

  it("handles retrying a failed job", async () => {
    (safeFetch as Mock).mockImplementation(
      (url: string, init?: RequestInit) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: mockJobs }),
          });
        }
        if (url === "/api/jobs/job-2/retry" && init?.method === "POST") {
          return Promise.resolve({ ok: true });
        }
        return Promise.reject(new Error("Unknown URL"));
      },
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getAllByLabelText("Retry").length).toBeGreaterThan(0);
    });

    // One failed job, one Retry: rows no longer carry hidden placeholder actions.
    fireEvent.click(screen.getByLabelText("Retry"));

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/jobs/job-2/retry",
        expect.objectContaining({ method: "POST" }),
      );
    });
  });

  it("handles pausing a pending job", async () => {
    (safeFetch as Mock).mockImplementation(
      (url: string, init?: RequestInit) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: mockJobs }),
          });
        }
        if (url === "/api/jobs/job-1/pause" && init?.method === "POST") {
          return Promise.resolve({ ok: true });
        }
        return Promise.reject(new Error("Unknown URL"));
      },
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getAllByLabelText("Pause").length).toBeGreaterThan(0);
    });

    const pauseButtons = screen.getAllByLabelText("Pause");
    fireEvent.click(pauseButtons[0]);

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/jobs/job-1/pause",
        expect.objectContaining({ method: "POST" }),
      );
    });
  });

  it("filters out old COMPLETED jobs on fetch", async () => {
    const oldCompletedJob = {
      id: "job-3",
      type: "qa",
      imageId: "img-3",
      status: "COMPLETED",
      payload: JSON.stringify({}),
      error: null,
      attempt: 1,
      maxAttempts: 3,
      createdAt: new Date(Date.now() - 20000).toISOString(),
      updatedAt: new Date(Date.now() - 15000).toISOString(),
    };
    const recentCompletedJob = {
      id: "job-4",
      type: "qa",
      imageId: "img-4",
      status: "COMPLETED",
      payload: JSON.stringify({}),
      error: null,
      attempt: 1,
      maxAttempts: 3,
      createdAt: new Date(Date.now() - 5000).toISOString(),
      updatedAt: new Date(Date.now() - 2000).toISOString(),
    };

    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            isPaused: false,
            jobs: [oldCompletedJob, recentCompletedJob],
          }),
        });
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      // Only the recent one survives the grace period, and as a finished `qa` it reads Done.
      const rows = screen.queryAllByRole("listitem");
      expect(rows).toHaveLength(1);
      expect(rows[0]).toHaveAttribute("aria-label", "QA: Done");
    });
  });

  it("shows a finished page that needs review, and a job deferred while its provider is parked", async () => {
    const at = new Date(Date.now() - 1000).toISOString();
    const later = new Date(Date.now() + 10 * 60 * 1000).toISOString();
    const job = (id: string, extra: Record<string, unknown>) => ({
      id,
      type: "translation",
      imageId: `img-${id}`,
      payload: JSON.stringify({ pageNumber: id === "r" ? 7 : 8 }),
      error: null,
      attempt: 1,
      maxAttempts: 3,
      createdAt: at,
      updatedAt: at,
      ...extra,
    });
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => ({
        isPaused: false,
        jobs: [
          job("r", { type: "qa", status: "NEEDS_REVIEW" }),
          job("d", { status: "PENDING", notBefore: later }),
        ],
      }),
    });

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() =>
      expect(
        screen.getByRole("listitem", { name: "Page 7: Done, needs review" }),
      ).toBeInTheDocument(),
    );
    const deferred = screen
      .getAllByRole("listitem")
      .map((row) => row.getAttribute("aria-label"))
      .find((label) => label?.startsWith("Page 8:"));
    expect(deferred).toMatch(
      /^Page 8: Provider paused, Translation retries at /,
    );
  });

  it("keeps a failed row when a newer job for the same page arrives", async () => {
    let emit: ((event: { type: string; data: string }) => void) | null = null;
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn((cb) => {
        emit = cb;
        return () => {};
      }),
    });
    const at = new Date(Date.now() - 1000).toISOString();
    const failed = {
      id: "job-f",
      type: "translation",
      imageId: "img-5",
      status: "FAILED",
      payload: JSON.stringify({ pageNumber: 5 }),
      error: "Declined",
      attempt: 3,
      maxAttempts: 3,
      createdAt: at,
      updatedAt: at,
    };
    let jobs: unknown[] = [failed];
    (safeFetch as Mock).mockImplementation(() =>
      Promise.resolve({
        ok: true,
        json: async () => ({ isPaused: false, jobs }),
      }),
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(
        screen.getByRole("listitem", { name: "Page 5: Failed at Translation" }),
      ).toBeInTheDocument(),
    );

    // A redo for another region of the same page starts: it gets its own row.
    const redo = {
      ...failed,
      id: "job-r",
      type: "region-redo-tl",
      status: "PROCESSING",
      error: null,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    };
    jobs = [failed, redo];
    act(() => {
      emit!({ type: "job_update", data: JSON.stringify(redo) });
    });
    await waitFor(() =>
      expect(screen.getAllByRole("listitem")).toHaveLength(2),
    );
    expect(
      screen.getByRole("listitem", { name: "Page 5: Failed at Translation" }),
    ).toBeInTheDocument();
  });

  it("keeps an older job's failure that lands after a newer job's row", async () => {
    let emit: ((event: { type: string; data: string }) => void) | null = null;
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn((cb) => {
        emit = cb;
        return () => {};
      }),
    });
    const older = new Date(Date.now() - 60_000).toISOString();
    const newer = new Date(Date.now() - 1000).toISOString();
    const base = {
      imageId: "img-6",
      payload: JSON.stringify({ pageNumber: 6 }),
      attempt: 1,
      maxAttempts: 3,
    };
    const running = {
      ...base,
      id: "job-new",
      type: "region-redo-tl",
      status: "PROCESSING",
      error: null,
      createdAt: newer,
      updatedAt: newer,
    };
    const failure = {
      ...base,
      id: "job-old",
      type: "translation",
      status: "FAILED",
      error: "Declined",
      createdAt: older,
      updatedAt: new Date().toISOString(),
    };
    let jobs: unknown[] = [running];
    (safeFetch as Mock).mockImplementation(() =>
      Promise.resolve({
        ok: true,
        json: async () => ({ isPaused: false, jobs }),
      }),
    );

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(screen.getAllByRole("listitem")).toHaveLength(1),
    );

    jobs = [running, failure];
    act(() => {
      emit!({ type: "job_update", data: JSON.stringify(failure) });
    });
    await waitFor(() =>
      expect(
        screen.getByRole("listitem", { name: "Page 6: Failed at Translation" }),
      ).toBeInTheDocument(),
    );
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
  });

  it("names the stage a finished job is waiting to be handed to", async () => {
    // One row per pipeline: fetchJobs keys by imageId, so a COMPLETED row means stage N is
    // done and stage N+1 has not been enqueued yet. Mid-chain stages should say what is
    // coming; stages that end the pipeline should not claim anything is.
    const completedAt = new Date(Date.now() - 1000).toISOString();
    const jobAt = (id: string, type: string) => ({
      id,
      type,
      imageId: `img-${id}`,
      status: "COMPLETED",
      payload: JSON.stringify({}),
      error: null,
      attempt: 1,
      maxAttempts: 3,
      createdAt: completedAt,
      updatedAt: completedAt,
    });

    (safeFetch as Mock).mockImplementation((url: string) => {
      if (url === "/api/jobs") {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            isPaused: false,
            jobs: [
              jobAt("a", "panel-detection"),
              jobAt("b", "ocr"),
              jobAt("c", "layout"),
              jobAt("d", "translation"),
              jobAt("e", "render"),
              jobAt("f", "qa-re-ocr"),
              jobAt("g", "qa"),
              jobAt("h", "region-redo-tl"),
            ],
          }),
        });
      }
      return Promise.reject(new Error("Unknown URL"));
    });

    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));

    await waitFor(() => {
      expect(screen.getAllByRole("listitem")).toHaveLength(8);
    });

    // Each mid-chain stage names what comes next. The strip folds layout into Translation, so
    // a finished OCR, a finished layout and a finished QA re-OCR all wait for Translation.
    const labels = screen
      .getAllByRole("listitem")
      .map((row) => row.getAttribute("aria-label"));
    const count = (text: string) =>
      labels.filter((label) => label?.endsWith(`: ${text}`)).length;
    expect(count("Waiting for OCR")).toBe(1);
    expect(count("Waiting for Translation")).toBe(3);
    expect(count("Waiting for Render")).toBe(1);
    expect(count("Waiting for QA")).toBe(1);

    // The terminal stages (a finished `qa`, a one-shot region redo) end the pipeline: they
    // read Done and must not claim a successor.
    expect(count("Done")).toBe(2);
    expect(labels.some((label) => /undefined|for\s*$/i.test(label ?? ""))).toBe(
      false,
    );

    // The filter counts fold the six hand-offs into Waiting.
    expect(screen.getByRole("tab", { name: "Waiting 6" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "All 8" })).toBeInTheDocument();
  });

  // AUDIT-F5 removed the 30s poll, and the 10s eviction of finished jobs was living inside
  // the polled `fetchJobs` — so nothing reaped them any more. A job that completes over SSE
  // has to age out on its own, with no second fetch, or the drawer fills up with finished
  // work until the user clears the queue by hand.
  it("evicts a job that completes over SSE once its grace period elapses, without refetching", async () => {
    vi.useFakeTimers();
    try {
      let emit: ((event: { type: string; data: string }) => void) | null = null;
      (useNotifications as Mock).mockReturnValue({
        subscribe: vi.fn((cb) => {
          emit = cb;
          return () => {};
        }),
      });

      const processing = {
        ...mockJobs[0],
        id: "job-live",
        imageId: "img-live",
        status: "PROCESSING",
      };
      (safeFetch as Mock).mockImplementation((url: string) => {
        if (url === "/api/jobs") {
          return Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: [processing] }),
          });
        }
        return Promise.reject(new Error("Unknown URL"));
      });

      render(<QueueManagerWrapper />);
      fireEvent.click(screen.getByTitle("Queue Manager"));
      await vi.waitFor(() => {
        expect(screen.getByText(/Page 3/i)).toBeInTheDocument();
      });

      const fetchCallsBefore = (safeFetch as Mock).mock.calls.length;

      // The pipeline finishes. This is the only signal the drawer gets — there is no
      // second /api/jobs fetch behind it.
      act(() => {
        emit!({
          type: "job_update",
          data: JSON.stringify({
            ...processing,
            jobId: processing.id,
            status: "COMPLETED",
            updatedAt: new Date().toISOString(),
          }),
        });
      });

      // Still on screen during the grace period — the eviction is deliberately not instant.
      expect(screen.getByText(/Page 3/i)).toBeInTheDocument();

      // Past the 10s grace the row must be gone on its own.
      await act(async () => {
        vi.advanceTimersByTime(20000);
      });

      await vi.waitFor(() => {
        expect(screen.queryByText(/Page 3/i)).toBeNull();
      });

      // And it must not have cost a network round-trip to get there.
      expect((safeFetch as Mock).mock.calls.length).toBe(fetchCallsBefore);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps pause in place on a running page, disabled, and says why", async () => {
    (safeFetch as Mock).mockImplementation((url: string) =>
      url === "/api/jobs"
        ? Promise.resolve({
            ok: true,
            json: async () => ({
              isPaused: false,
              jobs: [{ ...mockJobs[0], id: "run", status: "PROCESSING" }],
            }),
          })
        : Promise.reject(new Error("Unknown URL")),
    );
    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    const pause = await screen.findByLabelText("Pause");
    expect(pause).toBeDisabled();
    fireEvent.mouseOver(pause.parentElement!);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "Only pages waiting to start can be paused",
    );
  });

  it("lets keyboard users reach the reason a disabled pause is off", async () => {
    (safeFetch as Mock).mockImplementation((url: string) =>
      url === "/api/jobs"
        ? Promise.resolve({
            ok: true,
            json: async () => ({
              isPaused: false,
              jobs: [{ ...mockJobs[0], id: "run", status: "PROCESSING" }],
            }),
          })
        : Promise.reject(new Error("Unknown URL")),
    );
    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    const wrapper = (await screen.findByLabelText("Pause")).parentElement!;
    expect(wrapper).toHaveAttribute("tabindex", "0");
    // jsdom never matches :focus-visible, which MUI's Tooltip needs before it opens on focus.
    // Treat the focused element as keyboard-focused, as a browser does after Tab.
    const matches = Element.prototype.matches;
    const spy = vi
      .spyOn(Element.prototype, "matches")
      .mockImplementation(function (this: Element, selector: string) {
        return selector === ":focus-visible"
          ? this === document.activeElement
          : matches.call(this, selector);
      });
    try {
      act(() => wrapper.focus());
      expect(await screen.findByRole("tooltip")).toHaveTextContent(
        "Only pages waiting to start can be paused",
      );
    } finally {
      spy.mockRestore();
    }
  });

  it("keeps an enabled pause to a single tab stop", async () => {
    (safeFetch as Mock).mockImplementation((url: string) =>
      url === "/api/jobs"
        ? Promise.resolve({
            ok: true,
            json: async () => ({ isPaused: false, jobs: [mockJobs[0]] }),
          })
        : Promise.reject(new Error("Unknown URL")),
    );
    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    const pause = await screen.findByLabelText("Pause");
    expect(pause).toBeEnabled();
    expect(pause.parentElement).not.toHaveAttribute("tabindex");
  });

  it("opens a job's full error on tap or Enter, without hover", async () => {
    const longError =
      "TranslationError: " +
      "the provider closed the stream early. ".repeat(6).trim();
    (safeFetch as Mock).mockImplementation((url: string) =>
      url === "/api/jobs"
        ? Promise.resolve({
            ok: true,
            json: async () => ({
              isPaused: false,
              jobs: [{ ...mockJobs[1], error: longError }],
            }),
          })
        : Promise.reject(new Error("Unknown URL")),
    );
    render(<QueueManagerWrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    const details = await screen.findByTitle(longError);
    expect(details).toHaveAttribute("role", "button");
    expect(details).toHaveAttribute("aria-expanded", "false");
    expect(details).not.toHaveTextContent(longError);

    fireEvent.click(details);
    const full = await screen.findByRole("dialog", { name: "Full error" });
    expect(full).toHaveTextContent(longError);
    expect(details).toHaveAttribute("aria-expanded", "true");

    fireEvent.keyDown(full, { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Full error" }),
      ).not.toBeInTheDocument(),
    );

    fireEvent.keyDown(details, { key: "Enter" });
    expect(
      await screen.findByRole("dialog", { name: "Full error" }),
    ).toHaveTextContent(longError);
  });
});

describe("QueueManager: Needs review", () => {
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

  const Wrapper = ({ onOpenPage }: { onOpenPage?: (p: string) => void }) => {
    const [open, setOpen] = React.useState(false);
    return (
      <QueueManager
        token="t"
        forceOpen={open}
        onRequestOpen={() => setOpen(true)}
        onClose={() => setOpen(false)}
        onOpenPage={onOpenPage}
      />
    );
  };

  beforeEach(() => {
    vi.clearAllMocks();
    (useColorMode as Mock).mockReturnValue({ mode: "dark" });
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn(() => () => {}),
    });
  });

  it("lists pages with open regions, by page, and opens them in the Reader", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => ({
        isPaused: false,
        jobs: [],
        // Two pages sharing an image are two rows.
        reviewPages: [
          reviewPage(),
          reviewPage({ pageId: "page-2", pageNumber: 9, openRegions: 1 }),
        ],
      }),
    });
    const onOpenPage = vi.fn();
    render(<Wrapper onOpenPage={onOpenPage} />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(screen.getByText(/Page 5 · 3 regions to review/)).toBeVisible(),
    );
    expect(screen.getByText(/Page 9 · 1 region to review/)).toBeVisible();
    expect(
      screen.getByRole("tab", { name: "Needs review 2" }),
    ).toBeInTheDocument();
    // A review row is not a job: no Retry, Pause or Delete on it.
    const section = screen.getByRole("region", { name: "Needs review" });
    expect(section.querySelectorAll("button")).toHaveLength(2);
    fireEvent.click(screen.getAllByText("Open in Reader")[0]);
    expect(onOpenPage).toHaveBeenCalledWith("/chapters/ch-1/reader/5");
  });

  it("tells a failed load apart from nothing to review", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => ({ isPaused: false, jobs: [], reviewPages: null }),
    });
    render(<Wrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(
        screen.getByText(/The review list could not be loaded/),
      ).toBeVisible(),
    );
    expect(screen.queryByText("Nothing needs review.")).toBeNull();
  });

  it.each([
    [
      "an HTTP error",
      () => Promise.resolve({ ok: false, json: async () => ({}) }),
    ],
    ["a network error", () => Promise.reject(new Error("offline"))],
  ])(
    "says the review list is unavailable after %s, keeping the last pages",
    async (_, fail) => {
      let emit: ((event: { type: string; data: string }) => void) | null = null;
      (useNotifications as Mock).mockReturnValue({
        subscribe: vi.fn((cb) => {
          emit = cb;
          return () => {};
        }),
      });
      let failing = false;
      (safeFetch as Mock).mockImplementation(() =>
        failing
          ? fail()
          : Promise.resolve({
              ok: true,
              json: async () => ({
                isPaused: false,
                jobs: [],
                reviewPages: [reviewPage()],
              }),
            }),
      );
      render(<Wrapper />);
      fireEvent.click(screen.getByTitle("Queue Manager"));
      await waitFor(() =>
        expect(screen.getByText(/3 regions to review/)).toBeVisible(),
      );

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
    },
  );

  it("says the review list is unavailable when the first load fails", async () => {
    (safeFetch as Mock).mockRejectedValue(new Error("offline"));
    render(<Wrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(
        screen.getByText(/The review list could not be loaded\./),
      ).toBeVisible(),
    );
    expect(screen.queryByText("Nothing needs review.")).toBeNull();
    expect(screen.getByRole("button", { name: "Retry" })).toBeVisible();
  });

  it("keeps review rows through a queue clear, and refetches after review work settles", async () => {
    let emit: ((event: { type: string; data: string }) => void) | null = null;
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn((cb) => {
        emit = cb;
        return () => {};
      }),
    });
    const fetches: string[] = [];
    let pages = [reviewPage()];
    (safeFetch as Mock).mockImplementation((url: string) => {
      fetches.push(url);
      return Promise.resolve({
        ok: true,
        json: async () => ({ isPaused: false, jobs: [], reviewPages: pages }),
      });
    });
    render(<Wrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(screen.getByText(/3 regions to review/)).toBeVisible(),
    );

    act(() => {
      emit!({ type: "queue_cleared", data: JSON.stringify({ force: true }) });
    });
    expect(screen.getByText(/3 regions to review/)).toBeVisible();

    // The last issue is settled in the Reader; the redo's job finishing brings the refetch.
    pages = [];
    const before = fetches.length;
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
      () => expect(screen.queryByText(/regions to review/)).toBeNull(),
      { timeout: 4000 },
    );
    expect(fetches.length).toBe(before + 1);
  });

  it("refetches when another tab settles a review, once for a burst", async () => {
    let emit: ((event: { type: string; data: string }) => void) | null = null;
    (useNotifications as Mock).mockReturnValue({
      subscribe: vi.fn((cb) => {
        emit = cb;
        return () => {};
      }),
    });
    const fetches: string[] = [];
    let pages = [reviewPage()];
    (safeFetch as Mock).mockImplementation((url: string) => {
      fetches.push(url);
      return Promise.resolve({
        ok: true,
        json: async () => ({ isPaused: false, jobs: [], reviewPages: pages }),
      });
    });
    render(<Wrapper />);
    fireEvent.click(screen.getByTitle("Queue Manager"));
    await waitFor(() =>
      expect(screen.getByText(/3 regions to review/)).toBeVisible(),
    );

    // Another tab accepts the last two regions: two events, no job involved.
    pages = [];
    const before = fetches.length;
    act(() => {
      emit!({
        type: "review_changed",
        data: JSON.stringify({ pageId: "page-1" }),
      });
      emit!({
        type: "review_changed",
        data: JSON.stringify({ pageId: "page-1" }),
      });
    });
    await waitFor(
      () => expect(screen.queryByText(/regions to review/)).toBeNull(),
      { timeout: 4000 },
    );
    expect(fetches.length).toBe(before + 1);
  });
});
