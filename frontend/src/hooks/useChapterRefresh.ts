import { useCallback } from "react";
import type { Dispatch, SetStateAction } from "react";
import { safeFetch } from "../utils";
import type { Chapter } from "../types";

/**
 * Refetch the open chapter and swap it in, without the loading state a route change shows.
 *
 * Saved settings change what a chapter resolves to (its refusal alternates, whether fallbacks
 * are on), and the Reader's retry controls read those from the chapter. Nothing else refetches
 * it while the chapter stays open, so "Try another model" stayed disabled after a model was
 * added in Settings. A response for a chapter that is no longer open is dropped.
 */
export function useChapterRefresh(
  token: string | undefined,
  chapterId: string | undefined,
  setSelectedChapter: Dispatch<SetStateAction<Chapter | null>>,
) {
  return useCallback(async () => {
    if (!token || !chapterId) return;
    try {
      const res = await safeFetch(`/api/series/chapters/${chapterId}`, {
        headers: { Authorization: `Bearer ${token}` },
      });
      if (!res.ok) return;
      const chapter: Chapter = await res.json();
      setSelectedChapter((prev) => (prev?.id === chapter.id ? chapter : prev));
    } catch (err) {
      console.error("Failed to refresh the chapter after saving settings", err);
    }
  }, [token, chapterId, setSelectedChapter]);
}
