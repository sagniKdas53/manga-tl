/**
 * Same-tab signal that a page's review state may have changed: a region resolved, a redo settled,
 * a translation typed. The backend sends no event for a review action, so the Reader announces it
 * and the Queue's "Needs review" bucket refetches, coalesced.
 */
export const REVIEW_PAGES_CHANGED = "review-pages-changed";

export function announceReviewChange() {
  window.dispatchEvent(new Event(REVIEW_PAGES_CHANGED));
}
