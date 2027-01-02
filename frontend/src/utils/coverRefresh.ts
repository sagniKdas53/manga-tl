/** What a header cover needs from a series or chapter record. */
interface HasCover {
  id: string;
  renderedCoverUrl?: string | null;
}

/**
 * Takes only the translated cover from a freshly fetched record (`fresh`) into the one on screen
 * (`prev`). The pipeline refresh reloads the lists, but the series and chapter headers read their
 * own detail records, so without this the header keeps its old cover until navigation. Nothing
 * else is copied, so a refresh cannot overwrite a field the page is editing. Returns `prev` itself
 * when nothing changed, so React skips the render.
 */
export function withFreshCover<T extends HasCover>(
  prev: T | null,
  fresh: HasCover | null,
): T | null {
  if (!prev || !fresh || prev.id !== fresh.id) return prev;
  const next = fresh.renderedCoverUrl ?? null;
  if ((prev.renderedCoverUrl ?? null) === next) return prev;
  return { ...prev, renderedCoverUrl: next };
}
