import type { OcrRegion } from "../types";

/** Why "Try another model" (and "No context + fallback") cannot run for a region. */
export type AlternateBlock =
  "fallbacks-off" | "no-alternate" | "provider-blocked";

export interface AlternateAvailability {
  available: boolean;
  block: AlternateBlock | null;
  /** The plain sentence shown beside a disabled control, for every input method. */
  reason: string | null;
  /** The model a redo would ask, when one is eligible. */
  model: string | null;
}

export const ALTERNATE_BLOCK_REASONS: Record<AlternateBlock, string> = {
  "fallbacks-off": "Use Fallback Models is off for this chapter.",
  "no-alternate": "No distinct fallback model is configured for this provider.",
  "provider-blocked":
    "The provider blocked this request, so no model on it is asked again.",
};

/**
 * Whether a region redo with `startAtFallback` can ask anyone, decided the way the worker decides
 * it (refusal plan §4, worker `eligible_alternate`): fallbacks on, and a refusal alternate other
 * than the chapter's resolved primary. A region the provider blocked is not retried on that
 * provider either. The redo never quietly falls back to the primary, so a control that cannot run
 * says why instead of sending a request.
 */
export function alternateAvailability(opts: {
  region?: Pick<OcrRegion, "translationFailureReason"> | null;
  useFallbackModels: boolean;
  refusalModels?: string[] | null;
  primaryModel?: string | null;
}): AlternateAvailability {
  const blocked = (block: AlternateBlock): AlternateAvailability => ({
    available: false,
    block,
    reason: ALTERNATE_BLOCK_REASONS[block],
    model: null,
  });
  if (opts.region?.translationFailureReason === "provider_blocked")
    return blocked("provider-blocked");
  if (!opts.useFallbackModels) return blocked("fallbacks-off");
  const primary = (opts.primaryModel || "").trim();
  const model = (opts.refusalModels || [])
    .map((m) => (m || "").trim())
    .find((m) => m !== "" && m !== primary);
  if (!model) return blocked("no-alternate");
  return { available: true, block: null, reason: null, model };
}

/** The switches a region translation redo sends; OCR redos send neither. */
export interface RedoOptions {
  bareContext?: boolean;
  startAtFallback?: boolean;
}

/** A redo the Reader is waiting on, shown on the region it belongs to. */
export interface PendingRedo {
  /** Local key until the backend answers with the job's ID. */
  key: string;
  regionId: string;
  type: "ocr" | "translation";
  options: RedoOptions;
}

/** What a pending redo is doing, in words: "Redoing translation with another model, no context". */
export function pendingRedoLabel(redo: Pick<PendingRedo, "type" | "options">) {
  if (redo.type === "ocr") return "Redoing OCR";
  const parts: string[] = [];
  if (redo.options.startAtFallback) parts.push("with another model");
  if (redo.options.bareContext) parts.push("without context");
  return parts.length
    ? `Redoing translation ${parts.join(", ")}`
    : "Redoing translation";
}
