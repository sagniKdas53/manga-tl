import { renderHook, act } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach, type Mock } from "vitest";
import { useChapterRefresh } from "../../hooks/useChapterRefresh";
import { safeFetch } from "../../utils";
import type { Chapter } from "../../types";

vi.mock("../../utils", () => ({ safeFetch: vi.fn() }));

const chapter = (id: string, models: string[]) =>
  ({
    id,
    resolvedTlRefusalFallbackModels: models,
  }) as unknown as Chapter;

describe("useChapterRefresh", () => {
  beforeEach(() => vi.clearAllMocks());

  it("swaps in the refetched open chapter", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => chapter("ch-1", ["model-b"]),
    });
    let state: Chapter | null = chapter("ch-1", []);
    const set = vi.fn((next) => {
      state = typeof next === "function" ? next(state) : next;
    });
    const { result } = renderHook(() => useChapterRefresh("t", "ch-1", set));
    await act(() => result.current());
    expect(safeFetch).toHaveBeenCalledWith(
      "/api/series/chapters/ch-1",
      expect.objectContaining({ headers: { Authorization: "Bearer t" } }),
    );
    expect(state!.resolvedTlRefusalFallbackModels).toEqual(["model-b"]);
  });

  it("drops a response for a chapter that is no longer open", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => chapter("ch-1", ["model-b"]),
    });
    const other = chapter("ch-2", []);
    let state: Chapter | null = other;
    const set = vi.fn((next) => {
      state = typeof next === "function" ? next(state) : next;
    });
    const { result } = renderHook(() => useChapterRefresh("t", "ch-1", set));
    await act(() => result.current());
    expect(state).toBe(other);
  });

  it("does nothing outside a chapter, and keeps the chapter on a failed request", async () => {
    const set = vi.fn();
    const { result, rerender } = renderHook(
      ({ id }: { id?: string }) => useChapterRefresh("t", id, set),
      { initialProps: {} },
    );
    await act(() => result.current());
    expect(safeFetch).not.toHaveBeenCalled();

    (safeFetch as Mock).mockResolvedValue({ ok: false });
    rerender({ id: "ch-1" });
    await act(() => result.current());
    expect(set).not.toHaveBeenCalled();
  });
});
