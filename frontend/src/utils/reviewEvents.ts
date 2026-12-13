/**
 * Same-tab signal that a page's review state may have changed: a region resolved, a redo settled,
 * a translation typed. The Reader announces it and the Queue's "Needs review" bucket refetches,
 * coalesced. Other tabs (and devices) hear about the same edit from the backend's
 * `review_changed` SSE event, which the Queue handles the same way.
 */
export const REVIEW_PAGES_CHANGED = "review-pages-changed";

/** The backend's SSE event for a review edit committed anywhere; its data is `{pageId}`. */
export const REVIEW_CHANGED_EVENT = "review_changed";

export function announceReviewChange() {
  window.dispatchEvent(new Event(REVIEW_PAGES_CHANGED));
}
