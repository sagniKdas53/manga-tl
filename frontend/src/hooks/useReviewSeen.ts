import { useCallback, useEffect, useMemo, useState } from "react";
import type { ReviewPage } from "./useReviewPages";

/**
 * Read and cleared marks for the notification drawer's "Needs review" rows, kept in this browser.
 *
 * A mark names the regions that were open when it was made, not just the page: a page that gets
 * new review work (a region it did not have) reads as unread again, and a cleared page comes
 * back. A page whose regions only shrink keeps its mark. Marks change nothing on the server: the
 * regions stay open, the Reader still lists them, and the page is still counted as needing review
 * everywhere else.
 */
export const REVIEW_SEEN_STORAGE_KEY = "tlhub.reviewNotifications.v1";

interface Marks {
  /** pageId -> the open region keys when the row was read. */
  read: Record<string, string[]>;
  /** pageId -> the open region keys when the row was cleared. */
  cleared: Record<string, string[]>;
}

const EMPTY: Marks = { read: {}, cleared: {} };

/** The keys a mark is checked against: region IDs, or the count from an older backend. */
export function reviewRegionKeys(page: ReviewPage): string[] {
  return page.regions?.length
    ? page.regions.map((r) => r.id)
    : [`count:${page.openRegions}`];
}

const covers = (mark: string[] | undefined, page: ReviewPage) =>
  !!mark && reviewRegionKeys(page).every((key) => mark.includes(key));

function loadMarks(): Marks {
  try {
    const raw = localStorage.getItem(REVIEW_SEEN_STORAGE_KEY);
    if (!raw) return EMPTY;
    const parsed = JSON.parse(raw);
    const table = (value: unknown) =>
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, string[]>)
        : {};
    return { read: table(parsed?.read), cleared: table(parsed?.cleared) };
  } catch {
    return EMPTY;
  }
}

function saveMarks(marks: Marks) {
  try {
    localStorage.setItem(REVIEW_SEEN_STORAGE_KEY, JSON.stringify(marks));
  } catch {
    // Storage full or blocked: the marks last until the tab closes.
  }
}

export interface ReviewSeenState {
  /** Rows not cleared, in the list's order. */
  visible: ReviewPage[];
  /** Cleared rows: still open, hidden here until they get new review work. */
  cleared: ReviewPage[];
  /** Visible rows not marked read: what the bell and the tab count. */
  unreadCount: number;
  isRead: (page: ReviewPage) => boolean;
  markRead: (page: ReviewPage) => void;
  markAllRead: () => void;
  clear: (page: ReviewPage) => void;
  clearAll: () => void;
  /** Bring every cleared row back. */
  restoreCleared: () => void;
}

/**
 * @param pages the current "Needs review" list
 * @param loaded whether `pages` is a list the server answered (marks for pages no longer in it
 *   are dropped then, never on an empty list from before the first load or a failed one)
 */
export function useReviewSeen(
  pages: ReviewPage[],
  loaded: boolean,
): ReviewSeenState {
  const [marks, setMarks] = useState<Marks>(loadMarks);

  const update = useCallback((change: (prev: Marks) => Marks) => {
    setMarks((prev) => {
      const next = change(prev);
      if (next !== prev) saveMarks(next);
      return next;
    });
  }, []);

  // A page that left the list (its review is done, or it was deleted) needs no mark.
  useEffect(() => {
    if (!loaded) return;
    const live = new Set(pages.map((p) => p.pageId));
    const prune = (table: Record<string, string[]>) => {
      const kept = Object.entries(table).filter(([id]) => live.has(id));
      return kept.length === Object.keys(table).length
        ? table
        : Object.fromEntries(kept);
    };
    const timeout = setTimeout(
      () =>
        update((prev) => {
          const read = prune(prev.read);
          const cleared = prune(prev.cleared);
          return read === prev.read && cleared === prev.cleared
            ? prev
            : { read, cleared };
        }),
      0,
    );
    return () => clearTimeout(timeout);
  }, [pages, loaded, update]);

  const { visible, cleared } = useMemo(() => {
    const visible: ReviewPage[] = [];
    const cleared: ReviewPage[] = [];
    for (const page of pages)
      (covers(marks.cleared[page.pageId], page) ? cleared : visible).push(page);
    return { visible, cleared };
  }, [pages, marks.cleared]);

  const isRead = useCallback(
    (page: ReviewPage) => covers(marks.read[page.pageId], page),
    [marks.read],
  );
  const unreadCount = visible.filter((page) => !isRead(page)).length;

  const markRead = useCallback(
    (page: ReviewPage) =>
      update((prev) =>
        covers(prev.read[page.pageId], page)
          ? prev
          : {
              ...prev,
              read: { ...prev.read, [page.pageId]: reviewRegionKeys(page) },
            },
      ),
    [update],
  );
  const markAllRead = useCallback(
    () =>
      update((prev) => {
        const read = { ...prev.read };
        for (const page of visible) read[page.pageId] = reviewRegionKeys(page);
        return { ...prev, read };
      }),
    [update, visible],
  );
  const clear = useCallback(
    (page: ReviewPage) =>
      update((prev) => ({
        read: { ...prev.read, [page.pageId]: reviewRegionKeys(page) },
        cleared: { ...prev.cleared, [page.pageId]: reviewRegionKeys(page) },
      })),
    [update],
  );
  const clearAll = useCallback(
    () =>
      update((prev) => {
        const read = { ...prev.read };
        const cleared = { ...prev.cleared };
        for (const page of visible) {
          read[page.pageId] = reviewRegionKeys(page);
          cleared[page.pageId] = reviewRegionKeys(page);
        }
        return { read, cleared };
      }),
    [update, visible],
  );
  const restoreCleared = useCallback(
    () => update((prev) => ({ ...prev, cleared: {} })),
    [update],
  );

  return {
    visible,
    cleared,
    unreadCount,
    isRead,
    markRead,
    markAllRead,
    clear,
    clearAll,
    restoreCleared,
  };
}
