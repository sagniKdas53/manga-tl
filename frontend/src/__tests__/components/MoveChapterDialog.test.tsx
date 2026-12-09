import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { MoveChapterDialog } from "../../components/MoveChapterDialog";
import type { Chapter, Series, User } from "../../types";

const mockSafeFetch = vi.fn();
vi.mock("../../utils", () => ({
  safeFetch: (url: string, options?: RequestInit) =>
    mockSafeFetch(url, options),
}));

const user = { token: "t", role: "translator" } as unknown as User;
const from = {
  id: "s1",
  title: "One Piece",
  originalLanguage: "ja",
  sourceLanguage: "ja",
  targetLanguage: "en",
  readingDirection: "rtl",
  kind: "series",
} as Series;
const naruto = { ...from, id: "s2", title: "Naruto" } as Series;
const korean = {
  ...from,
  id: "s3",
  title: "Solo Leveling",
  sourceLanguage: "ko",
  originalLanguage: "ko",
} as Series;
const chapter = {
  id: "c6",
  seriesId: "s1",
  chapterNumber: 6,
  title: "",
} as Chapter;

const ok = (body: unknown, status = 200) =>
  Promise.resolve({
    ok: status < 400,
    status,
    json: () => Promise.resolve(body),
  });

const pick = async (name: string) => {
  fireEvent.mouseDown(screen.getByRole("combobox", { name: "Move to" }));
  fireEvent.click(await screen.findByRole("option", { name }));
};

/** The body of the last move request (the real move; a dry run, if any, comes first). */
const moveBody = () => {
  const [, init] = [...mockSafeFetch.mock.calls]
    .reverse()
    .find(([url]) => String(url).endsWith("/move"))!;
  return JSON.parse(init.body as string);
};

describe("MoveChapterDialog", () => {
  beforeEach(() => {
    mockSafeFetch.mockReset();
    mockSafeFetch.mockImplementation((url: string) => {
      if (url.startsWith("/api/series?"))
        return ok({ content: [from, naruto, korean] });
      if (url.startsWith("/api/series/s2/chapters"))
        return ok({ content: [{ chapterNumber: 6 }, { chapterNumber: 7.5 }] });
      if (url.startsWith("/api/series/s3/chapters")) return ok({ content: [] });
      if (url.endsWith("/move"))
        return ok({ chapter: { ...chapter, seriesId: "s2" }, series: naruto });
      return Promise.reject(new Error(`unexpected ${url}`));
    });
  });

  it("moves into another series, suggesting the next free number when its own is taken", async () => {
    const onMoved = vi.fn();
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={onMoved}
      />,
    );
    // Only series (no one-shots) are listed, and never the chapter's own.
    await waitFor(() =>
      expect(mockSafeFetch.mock.calls[0][0]).toContain("kind=series"),
    );
    fireEvent.mouseDown(screen.getByRole("combobox", { name: "Move to" }));
    expect(
      await screen.findByRole("option", { name: "Library (as a one-shot)" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "One Piece" })).toBeNull();
    fireEvent.click(screen.getByRole("option", { name: "Naruto" }));

    const number = await screen.findByLabelText(/Chapter number/);
    await waitFor(() => expect(number).toHaveValue(8));

    // A taken number is shown before confirming, and Move waits for a free one.
    fireEvent.change(number, { target: { value: "6" } });
    expect(
      screen.getByText(/Naruto already has chapter 6. Next free: 8./),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Move" })).toBeDisabled();
    fireEvent.change(number, { target: { value: "9" } });

    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() => expect(onMoved).toHaveBeenCalled());
    expect(moveBody()).toEqual({
      seriesId: "s2",
      chapterNumber: 9,
      keepSettings: true,
    });
  });

  it("moves out to the library as a one-shot, and can let the new series' settings apply", async () => {
    const onMoved = vi.fn();
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={onMoved}
      />,
    );
    await pick("Library (as a one-shot)");
    expect(screen.queryByLabelText(/Chapter number/)).toBeNull();
    expect(screen.getByText("One Piece — Chapter 6")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("checkbox", {
        name: "Keep this chapter's models and settings",
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() => expect(onMoved).toHaveBeenCalled());
    expect(moveBody()).toEqual({ oneshot: true, keepSettings: false });
  });

  it("warns about a setting it can't keep, and moves only when told to move anyway", async () => {
    const onMoved = vi.fn();
    const bodies: Record<string, unknown>[] = [];
    mockSafeFetch.mockImplementation((url: string, init?: RequestInit) => {
      if (url.startsWith("/api/series?"))
        return ok({ content: [from, naruto, korean] });
      if (url.startsWith("/api/series/s3/chapters")) return ok({ content: [] });
      if (url.endsWith("/move")) {
        const body = JSON.parse(init!.body as string);
        bodies.push(body);
        return body.dryRun
          ? ok({ unkeptSettings: ["qaVlmModel"] })
          : ok({ chapter: { ...chapter, seriesId: "s3" }, series: korean });
      }
      return Promise.reject(new Error(`unexpected ${url}`));
    });
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={onMoved}
      />,
    );
    await pick("Solo Leveling");
    await screen.findByLabelText(/Chapter number/);

    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    expect(
      await screen.findByText(/can't be kept: QA VLM model/),
    ).toBeInTheDocument();
    expect(onMoved).not.toHaveBeenCalled();
    expect(bodies).toEqual([
      { seriesId: "s3", chapterNumber: 6, keepSettings: true, dryRun: true },
    ]);

    fireEvent.click(screen.getByRole("button", { name: "Move anyway" }));
    await waitFor(() => expect(onMoved).toHaveBeenCalled());
    expect(bodies[1]).toEqual({
      seriesId: "s3",
      chapterNumber: 6,
      keepSettings: true,
    });
  });

  it("locks the choice while the dry run is out, so the move sent is the one on screen", async () => {
    let answerDryRun: (body: unknown) => void = () => {};
    mockSafeFetch.mockImplementation((url: string, init?: RequestInit) => {
      if (url.startsWith("/api/series?"))
        return ok({ content: [from, naruto, korean] });
      if (url.startsWith("/api/series/s2/chapters")) return ok({ content: [] });
      if (url.startsWith("/api/series/s3/chapters")) return ok({ content: [] });
      if (url.endsWith("/move") && JSON.parse(init!.body as string).dryRun)
        return new Promise((resolve) => {
          answerDryRun = (body) =>
            resolve({
              ok: true,
              status: 200,
              json: () => Promise.resolve(body),
            });
        });
      return Promise.reject(new Error(`unexpected ${url}`));
    });
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={vi.fn()}
      />,
    );
    await pick("Solo Leveling");
    await screen.findByLabelText(/Chapter number/);
    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() =>
      expect(
        mockSafeFetch.mock.calls.some(([url]) => String(url).endsWith("/move")),
      ).toBe(true),
    );

    // Nothing the request is made of can change while the dry run is out.
    expect(screen.getByRole("combobox", { name: "Move to" })).toBeDisabled();
    expect(screen.getByLabelText(/Chapter number/)).toBeDisabled();
    expect(
      screen.getByRole("checkbox", { name: /Keep this chapter's models/ }),
    ).toBeDisabled();

    answerDryRun({ unkeptSettings: ["qaVlmModel"] });
    expect(await screen.findByText(/can't be kept/)).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Move to" })).toBeEnabled();
    expect(
      screen.getByRole("button", { name: "Move anyway" }),
    ).toBeInTheDocument();
  });

  it("does not offer the library to a chapter that is already a one-shot", async () => {
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={{ ...from, kind: "oneshot" }}
        onMoved={vi.fn()}
      />,
    );
    fireEvent.mouseDown(screen.getByRole("combobox", { name: "Move to" }));
    expect(
      await screen.findByRole("option", { name: "Naruto" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("option", { name: "Library (as a one-shot)" }),
    ).toBeNull();
  });

  it("says when the destination translates other languages, and still allows the move", async () => {
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={vi.fn()}
      />,
    );
    await pick("Solo Leveling");
    expect(
      await screen.findByText(
        /Solo Leveling translates ko → en; this chapter was translated ja → en/,
      ),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move" })).toBeEnabled(),
    );
  });

  it("can move a chapter numbered 0, the number a chapter gets by default", async () => {
    const onMoved = vi.fn();
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={{ ...chapter, chapterNumber: 0 }}
        series={from}
        onMoved={onMoved}
      />,
    );
    await pick("Solo Leveling");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move" })).toBeEnabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() => expect(onMoved).toHaveBeenCalled());
    expect(moveBody()).toEqual({
      seriesId: "s3",
      chapterNumber: 0,
      keepSettings: true,
    });
  });

  it("takes the server's next free number when the number was taken meanwhile", async () => {
    mockSafeFetch.mockImplementation((url: string) => {
      if (url.startsWith("/api/series?")) return ok({ content: [korean] });
      if (url.startsWith("/api/series/s3/chapters")) return ok({ content: [] });
      if (url.endsWith("/move"))
        return ok(
          {
            message: "Chapter 6 already exists in Solo Leveling.",
            nextFreeNumber: 12,
          },
          409,
        );
      return Promise.reject(new Error(`unexpected ${url}`));
    });
    const onMoved = vi.fn();
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={onMoved}
      />,
    );
    await pick("Solo Leveling");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move" })).toBeEnabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    expect(
      await screen.findByText("Chapter 6 already exists in Solo Leveling."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText(/Chapter number/)).toHaveValue(12);
    expect(onMoved).not.toHaveBeenCalled();
  });

  it("lists series from every page, not only the first", async () => {
    mockSafeFetch.mockImplementation((url: string) => {
      if (url.startsWith("/api/series?page=0"))
        return ok({ content: [naruto], totalPages: 2 });
      if (url.startsWith("/api/series?page=1"))
        return ok({ content: [korean], totalPages: 2 });
      return Promise.reject(new Error(`unexpected ${url}`));
    });
    render(
      <MoveChapterDialog
        open
        onClose={vi.fn()}
        user={user}
        chapter={chapter}
        series={from}
        onMoved={vi.fn()}
      />,
    );
    fireEvent.mouseDown(screen.getByRole("combobox", { name: "Move to" }));
    expect(
      await screen.findByRole("option", { name: "Solo Leveling" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "Naruto" })).toBeInTheDocument();
  });
});
