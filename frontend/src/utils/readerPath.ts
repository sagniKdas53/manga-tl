import type { Notification } from "../components/useNotifications";

/** The Reader path for a page: `/chapters/{id}/reader/{pageNumber}`. */
export const readerPagePath = (
  chapterId: string,
  pageNumber: number | string,
) => `/chapters/${chapterId}/reader/${pageNumber}`;

/**
 * The Reader path a notification points at, when it names a page: the backend puts the page's
 * `chapterId` and `pageNumber` in the context (#421). Older notifications carry neither.
 */
export const notificationPagePath = (n: Notification): string | null =>
  n.context?.chapterId && n.context.pageNumber
    ? readerPagePath(n.context.chapterId, n.context.pageNumber)
    : null;
