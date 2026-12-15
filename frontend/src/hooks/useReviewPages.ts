import { useCallback, useEffect, useRef, useState } from "react";
import { safeFetch } from "../utils";
import {
  REVIEW_CHANGED_EVENT,
  REVIEW_PAGES_CHANGED,
} from "../utils/reviewEvents";
import type { SSEEvent } from "../components/useNotifications";

/**
 * A page with unresolved review work (refusal plan §7): from current region state, not from a job,
 * so a page whose job finished long ago still shows, a restart keeps it, and settling the page in
 * the Reader drops it. Locations and counts only.
 */
/** What an open region needs, in the Reader's words (`regionIssues.ts`). */
export type ReviewRegionKind =
  "qa" | "cleanup" | "declined" | "blocked" | "unreadable" | "failed";

export interface ReviewRegion {
  id: string;
  bubbleReadingOrder?: number | null;
  kind: ReviewRegionKind;
}

export interface ReviewPage {
  pageId: string;
  pageNumber: number;
  chapterId: string;
  chapterNumber?: number | null;
  chapterTitle?: string | null;
  seriesId: string;
  seriesTitle?: string | null;
  openRegions: number;
  /** Which regions are open. Missing from a backend older than the drawer's quick actions. */
  regions?: ReviewRegion[];
}

/**
 * The stages whose end can open or settle review work: translation failures, QA verdicts and
 * cleanup findings. An OCR or render finishing changes no review row, so it costs no refetch.
 */
const REVIEW_AFFECTING_TYPES = new Set([
  "translation",
  "qa",
  "qa-re-ocr",
  "cleanup",
  "manual-cleanup",
  "region-redo-tl",
  "region-redo-ocr",
]);

/** Coalesce bursts of job updates and review edits into one refetch. */
export const REVIEW_REFRESH_DELAY_MS = 1500;

export interface ReviewPagesState {
  pages: ReviewPage[];
  /** The last load failed: `pages` is the last list that loaded, not "nothing to review". */
  failed: boolean;
  /** A load has succeeded since sign-in: an empty `pages` means nothing to review. */
  loaded: boolean;
  /** Load the list now (the Retry button). */
  refresh: () => void;
}

/**
 * The "Needs review" list for the notification drawer (#421), from `GET /api/jobs/review-pages`.
 *
 * Loaded once on sign-in, again whenever `open` turns true, and after work that can change it:
 * a review-affecting job settling (`job_update`), a review edit in another tab or device
 * (`review_changed`), or one in this tab (`REVIEW_PAGES_CHANGED`). Those land on one coalescing
 * timer, so a burst costs one request. Never polled.
 */
export function useReviewPages(
  token: string | null | undefined,
  subscribe: ((cb: (event: SSEEvent) => void) => () => void) | undefined,
  open: boolean,
): ReviewPagesState {
  const [state, setState] = useState<{
    pages: ReviewPage[];
    failed: boolean;
    loaded: boolean;
  }>({
    pages: [],
    failed: false,
    loaded: false,
  });

  const load = useCallback(async () => {
    if (!token) return;
    // A request that fails says nothing about review work: keep the last pages and say so.
    const unavailable = () => setState((prev) => ({ ...prev, failed: true }));
    try {
      const res = await safeFetch("/api/jobs/review-pages", {
        headers: { Authorization: `Bearer ${token}` },
      });
      if (!res.ok) return unavailable();
      const data = await res.json();
      if (Array.isArray(data?.reviewPages))
        setState({
          pages: data.reviewPages as ReviewPage[],
          failed: false,
          loaded: true,
        });
      else unavailable();
    } catch (err) {
      console.error("Failed to fetch the review pages", err);
      unavailable();
    }
  }, [token]);

  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scheduleRefresh = useCallback(() => {
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      void load();
    }, REVIEW_REFRESH_DELAY_MS);
  }, [load]);
  useEffect(
    () => () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    },
    [],
  );

  // Signed out: forget the last user's list.
  useEffect(() => {
    if (token) return;
    const timeout = setTimeout(
      () => setState({ pages: [], failed: false, loaded: false }),
      0,
    );
    return () => clearTimeout(timeout);
  }, [token]);

  useEffect(() => {
    if (!token) return;
    const timeout = setTimeout(() => void load(), 0);
    return () => clearTimeout(timeout);
  }, [token, load]);

  useEffect(() => {
    if (!token || !open) return;
    const timeout = setTimeout(() => void load(), 0);
    return () => clearTimeout(timeout);
  }, [token, open, load]);

  useEffect(() => {
    if (!token) return;
    window.addEventListener(REVIEW_PAGES_CHANGED, scheduleRefresh);
    return () =>
      window.removeEventListener(REVIEW_PAGES_CHANGED, scheduleRefresh);
  }, [token, scheduleRefresh]);

  useEffect(() => {
    if (!token || !subscribe) return;
    return subscribe((event) => {
      if (event.type === REVIEW_CHANGED_EVENT) {
        scheduleRefresh();
      } else if (event.type === "job_update") {
        try {
          const data = JSON.parse(event.data);
          if (
            REVIEW_AFFECTING_TYPES.has(data.type) &&
            (data.status === "COMPLETED" ||
              data.status === "FAILED" ||
              data.status === "NEEDS_REVIEW")
          )
            scheduleRefresh();
        } catch {
          // The Queue logs a malformed job_update; nothing to refresh here.
        }
      }
    });
  }, [token, subscribe, scheduleRefresh]);

  const refresh = useCallback(() => void load(), [load]);
  return {
    pages: state.pages,
    failed: state.failed,
    loaded: state.loaded,
    refresh,
  };
}
