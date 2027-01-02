/**
 * Same-tab signal that a page's review state may have changed: a region resolved, a redo settled,
 * a translation typed. The Reader announces it and the notification drawer's "Needs review" list
 * refetches, coalesced (`useReviewPages`). Other tabs (and devices) hear about the same edit from
 * the backend's `review_changed` SSE event, which lands on the same timer.
 */
export const REVIEW_PAGES_CHANGED = "review-pages-changed";

/** The backend's SSE event for a review edit committed anywhere; its data is `{pageId}`. */
export const REVIEW_CHANGED_EVENT = "review_changed";

export function announceReviewChange() {
  window.dispatchEvent(new Event(REVIEW_PAGES_CHANGED));
}
