import type {
  ReviewPage,
  ReviewRegion,
  ReviewRegionKind,
} from "../hooks/useReviewPages";

/** The redos a review row offers: the Reader's per-region retries, for every open region at once. */
export type ReviewRedo = "translation" | "ocr";

const KIND_LABELS: Record<ReviewRegionKind, [string, string]> = {
  qa: ["QA flagged", "QA flagged"],
  cleanup: ["no lettering found", "no lettering found"],
  declined: ["declined by the model", "declined by the model"],
  blocked: ["blocked by the provider", "blocked by the provider"],
  unreadable: ["source unreadable", "sources unreadable"],
  failed: ["translation failed", "translations failed"],
};

/** "3 regions to review: 2 QA flagged, 1 declined by the model". */
export function reviewSummary(page: ReviewPage): string {
  const head = `${page.openRegions} ${page.openRegions === 1 ? "region" : "regions"} to review`;
  if (!page.regions?.length) return head;
  const counts = new Map<ReviewRegionKind, number>();
  for (const r of page.regions)
    counts.set(r.kind, (counts.get(r.kind) ?? 0) + 1);
  const parts = [...counts].map(
    ([kind, n]) => `${n} ${KIND_LABELS[kind]?.[n === 1 ? 0 : 1] ?? kind}`,
  );
  return `${head}: ${parts.join(", ")}`;
}

/**
 * The regions a redo is offered for. A cleanup finding ("no lettering found") is about the
 * erase, not the reading: the Reader offers neither redo on it, and neither does the drawer.
 */
export function redoableRegions(page: ReviewPage): ReviewRegion[] {
  return (page.regions ?? []).filter((r) => r.kind !== "cleanup");
}
