export interface User {
  token: string;
  id: string;
  email: string;
  displayName: string;
  role: string;
}

export interface Series {
  id: string;
  title: string;
  originalLanguage: string;
  readingDirection: string;
  coverImageUrl?: string | null;
  /** Thumbnail of the cover page's current render (the translated cover); null keeps `coverImageUrl`. */
  renderedCoverUrl?: string | null;
  sourceLanguage?: string;
  targetLanguage?: string;
  ocrProvider?: string;
  ocrModel?: string;
  tlProvider?: string;
  tlModel?: string;
  qaProvider?: string;
  qaLlmModel?: string;
  qaVlmModel?: string;
  qaMode?: string;
  routingStrategy?: string;
  cleanupMode?: string;
  /** OCR grouping threshold override, in characters; null inherits. */
  ocrMergeThreshold?: number | null;
  /** E2: set tilted text at its angle on OCR; null inherits. */
  ocrTextAngle?: boolean | null;
  cleanupHaloGrow?: boolean | null;
  useFallbackModels?: boolean | null;
  resolvedUseFallbackModels?: boolean;
  /** Refusal plan §4: own "models to try when a model refuses"; null inherits, [] is none. */
  tlRefusalFallbackModels?: string[] | null;
  /** Model sync (#441): own fallback lists per stage; a stage left out inherits. */
  fallbackModels?: Partial<
    Record<"ocr" | "tl" | "qaLlm" | "qaVlm", string[] | null>
  > | null;
  createdAt?: string;
  updatedAt?: string;
  /** #226: a one-shot is a series holding exactly one chapter. */
  kind?: "series" | "oneshot";
  /** A one-shot's only chapter, so its library card opens it directly. */
  oneshotChapterId?: string | null;
}

export const isOneshot = (series: Pick<Series, "kind"> | null | undefined) =>
  series?.kind === "oneshot";

export interface ResolvedModelSlot {
  provider: string;
  model: string;
  source: "global" | "series" | "chapter";
}

export interface ResolvedQaSlot {
  provider: string;
  llmModel: string;
  vlmModel: string;
  mode: string;
  source: "global" | "series" | "chapter";
}

export interface Chapter {
  id: string;
  seriesId: string;
  chapterNumber: number;
  title: string;
  coverImageUrl?: string | null;
  /** Thumbnail of the cover page's current render (the translated cover); null keeps `coverImageUrl`. */
  renderedCoverUrl?: string | null;
  ocrProvider?: string;
  ocrModel?: string;
  tlProvider?: string;
  tlModel?: string;
  qaProvider?: string;
  qaLlmModel?: string;
  qaVlmModel?: string;
  qaMode?: string;
  routingStrategy?: string;
  cleanupMode?: string;
  /** OCR grouping threshold override, in characters; null inherits. */
  ocrMergeThreshold?: number | null;
  /** E2: set tilted text at its angle on OCR; null inherits. */
  ocrTextAngle?: boolean | null;
  cleanupHaloGrow?: boolean | null;
  useFallbackModels?: boolean | null;
  resolvedUseFallbackModels?: boolean;
  /** Refusal plan §4: own "models to try when a model refuses"; null inherits, [] is none. */
  tlRefusalFallbackModels?: string[] | null;
  /**
   * The ordered refusal alternates of the chapter's resolved translation provider: what a region
   * redo's job will carry. "Try another model" can run only when one of them differs from the
   * resolved primary (utils/retryAvailability.ts).
   */
  resolvedTlRefusalFallbackModels?: string[];
  /** Model sync (#441): own fallback lists per stage; a stage left out inherits. */
  fallbackModels?: Partial<
    Record<"ocr" | "tl" | "qaLlm" | "qaVlm", string[] | null>
  > | null;
  /** Every stage's list as the chapter's jobs resolve it. */
  resolvedFallbackModels?: Partial<
    Record<"ocr" | "tl" | "qaLlm" | "qaVlm", string[] | null>
  >;
  useContextMemory?: boolean;
  pageCount?: number;
  createdAt?: string;
  updatedAt?: string;
  resolvedOcr?: ResolvedModelSlot;
  resolvedTranslation?: ResolvedModelSlot;
  resolvedQa?: ResolvedQaSlot;
}

export interface Page {
  id: string;
  pageNumber: number;
  imageId: string;
  filename: string;
  url: string;
  thumbnailUrl?: string;
  chapterId?: string;
  /**
   * AUDIT-F26. When the pipeline last rendered this page, or null if it never has.
   *
   * Every other field here is fixed at upload, which is why re-fetching `/pages` after a
   * translation used to return identical JSON and the grid could not update. This is the one
   * field a pipeline run changes.
   */
  lastRenderedAt?: string | null;
  /** Thumbnail of the page's current render, pinned to its revision; null until one exists. */
  renderedThumbnailUrl?: string | null;
}

export interface Panel {
  id: string;
  bboxX: number;
  bboxY: number;
  bboxW: number;
  bboxH: number;
  gridRow: number;
  gridCol: number;
  readingOrder: number;
}

export interface OcrRegion {
  id: string;
  text: string;
  translatedText?: string | null;
  approved?: boolean;
  detectedLanguage: string;
  confidence: number;
  rotation: number;
  bboxX: number;
  bboxY: number;
  bboxW: number;
  bboxH: number;
  panelReadingOrder: number;
  bubbleReadingOrder: number;
  bubbleX?: number | null;
  bubbleY?: number | null;
  bubbleW?: number | null;
  bubbleH?: number | null;
  /**
   * E2 (#180): set only on a region the worker turned (`rotation` != 0): the level box that,
   * turned by `rotation` about its centre, runs along the text. Its text elements start there.
   */
  textAreaX?: number | null;
  textAreaY?: number | null;
  textAreaW?: number | null;
  textAreaH?: number | null;
  backgroundColor?: string | null;
  qaStatus?:
    | "passed"
    | "failed"
    | "direct_fix"
    | "fixed"
    | "reject_sfx"
    | "manual_review"
    | "cleanup_review"
    | "rejected"
    | "layout_accepted"
    | null;
  translationFailed?: boolean | null;
  /**
   * Why the last translation attempt produced nothing. "refused" means a model declined the
   * region -- not that the app or the provider failed, and not a verdict on the artwork: a model
   * often declines a page another model translates without comment. "unreadable" means it could
   * not make out the source, so the fix is re-OCR. "unavailable" means a timeout or a provider
   * error, so the fix is to try again. "provider_blocked" means the provider's own filter stopped
   * the request, so no model on that provider is asked again for it. "no_alternate" means "Try
   * another model" was asked for with no eligible model to try, so nothing was asked at all.
   * "delivery_uncertain" means the request reached the provider but the reply was lost (a read
   * timeout or a dropped connection), so the call may have been charged; it is not re-sent on its
   * own, to avoid paying twice.
   *
   * Describes the last attempt, and the backend clears it as soon as an attempt produces text.
   * Never use it to decide whether to offer a retry.
   */
  translationFailureReason?:
    | "refused"
    | "unreadable"
    | "unavailable"
    | "rejected"
    | "provider_blocked"
    | "no_alternate"
    | "delivery_uncertain"
    | null;
  /**
   * The model's last stated reason for declining. It can come from an earlier attempt than the
   * last one -- it is kept until the region is translated -- so show it as the model's claim.
   */
  translationRefusalDetail?: string | null;
  regionType?: string | null;
  qaScore?: number | null;
  qaFeedback?: string | null;
  bubbleId?: string | null;
  detectionConfidence?: number | null;
  maskPolygon?: string | null;
  safeTextX?: number | null;
  safeTextY?: number | null;
  safeTextW?: number | null;
  safeTextH?: number | null;
  /** Set when the region has a worker (or plain-plate) cleanup patch; see tracker R7. */
  cleanupPatchSha256?: string | null;
  /** How OCR's pieces were grouped into this region; read with `ocrFragmentsOf` (#243). */
  ownershipProvenance?: Record<string, unknown> | null;
}

export interface ConversationRegion {
  regionId: string;
  position: number;
}

export interface Conversation {
  id: string;
  sceneType: string;
  regions: ConversationRegion[];
}

export interface Layer {
  id: string;
  type: string; // translation | ocr | notes | mask | sfx | inpainting | group
  targetLanguage?: string | null;
  // AUDIT-F25. Nullable in the database and `Option<bool>` in the model, so the API really can
  // send `null` and this used to lie about it. A null is *hidden*: that is what the canvas does,
  // what the hidden-count does, and — decisively — what the worker's renderer does
  // (`el.get("visible", True)` returns None for an explicit null, which is falsy), so a null-
  // visible element is absent from the rendered PNG. Read it with a falsy check or `=== true`;
  // never `!== false`.
  visible: boolean | null;
  zOrder: number;
  metadataJson?: Record<string, unknown> | null;
  createdAt: string;
  /** F3 (#178): the group this layer sits in; see `utils/layerTree.ts`. */
  parentId?: string | null;
}

export interface LayerElement {
  id: string;
  layerId: string;
  regionId?: string | null;
  region?: OcrRegion | null;
  text?: string | null;
  font?: string | null;
  size?: number | null;
  autoSize: boolean;
  maxWidth?: number | null;
  maxHeight?: number | null;
  wordWrap: boolean;
  rotation: number;
  x: number;
  y: number;
  /** Nullable, and a null is hidden — see the note on {@link Layer.visible}. */
  visible: boolean | null;
  overflow: boolean;
  isManuallyEdited: boolean;
  editedAt?: string | null;
  backgroundColor?: string | null;
  textColor?: string | null;
  fontWeight?: string | null;
  fontStyle?: string | null;
  boxShape?: string | null;
  maskPolygon?: string | null;
  layerType?: string | null;
  layerVisible?: boolean | null;
  layerMetadata?: Record<string, unknown> | null;
  /** Inpainting elements only (tracker R7): the cleanup patch this element draws. */
  cleanupRef?: CleanupRef | null;
  /** Inpainting elements only: drawing opacity in [0, 1]; null is opaque. */
  opacity?: number | null;
  /** Inpainting elements only (#237): hidden by hiding its region's text, which shows it again. */
  hiddenWithText?: boolean | null;
}

/** What an Inpainting element draws: content-addressed assets under the page's scene-assets. */
export interface CleanupRef {
  patchSha256: string;
  patchByteLength: number;
  maskSha256: string;
  maskByteLength: number;
  generatorSha256: string;
  /** The worker's bounds for the patch, where "reset" puts it back. */
  bounds: { x: number; y: number; width: number; height: number };
  /** Paint position within its layer. */
  order: number;
}

export interface LayerEditHistory {
  id: string;
  layerElementId: string;
  previousValueJson: string;
  newValueJson: string;
  editedBy?: User | null;
  editedAt: string;
}

export interface CustomModel {
  provider: string;
  /** The catalog's task key: "ocr" | "tl" | "qaLLM" | "qaVLM". */
  task: string;
  id: string;
}

export interface ModelEntry {
  id: string;
  name: string;
  free?: boolean;
  /** A model ID typed in by the owner rather than published in the catalog. */
  custom?: boolean;
  pricing?: {
    currency?: string;
    promptPerMillion?: number;
    completionPerMillion?: number;
    cacheReadPerMillion?: number;
    request?: number;
    image?: number;
    note?: string;
    source?: string;
  };
  /**
   * Reasoning capability from the catalog: `{}` for a model that does not reason; absent when
   * nothing is known (a custom ID). Settings offers an effort only for models that publish one.
   */
  reasoning?: {
    mandatory?: boolean;
    supportedEfforts?: string[];
    supportsMaxTokens?: boolean;
    defaultEffort?: string;
  };
}

export interface SystemSettingsDto {
  ocrVlmModelList: string[];
  tlLlmModelList: string[];
  qaLlmModelList: string[];
  qaVlmModelList: string[];
  routingStrategy?: string;

  ocrProvider: string;
  ocrModel: string;
  tlProvider: string;
  tlModel: string;
  qaProvider: string;
  qaLlmModel: string;
  qaVlmModel: string;

  disableLocalOcr?: boolean;
  localOcrModel?: string;
  disableLocalLlm?: boolean;
  qaMode?: string;
  useFallbackModels?: boolean;
  /**
   * Refusal plan §4: the ordered models to try when a model declines a region, for `tlProvider`.
   * Exact catalog IDs; an empty array is a saved "none" and is not refilled from the environment.
   */
  tlRefusalFallbackModels?: string[];
  /** Vision QA alternates, in order, for `qaProvider`. Same rules. */
  qaVlmFallbackModels?: string[];
  /** Model sync (#441): OCR models to try next, in order, for `ocrProvider`. Same rules. */
  ocrFallbackModels?: string[];
  /** Translation models to try next, for `tlProvider` (not the refusal list). */
  tlFallbackModels?: string[];
  /** Text QA models to try next, for `qaProvider`. */
  qaLlmFallbackModels?: string[];
  /**
   * Refusal plan §6: reasoning effort for translation calls (see `utils/reasoningEfforts`), or ""
   * for the model's default. The worker applies it only to models that publish reasoning controls.
   */
  tlReasoningEffort?: string;
  /** Reasoning effort for QA calls. Same rules. */
  qaReasoningEffort?: string;
  /**
   * Model sync may fill empty fallback lists, and replace a withdrawn model that has none, with
   * the provider's free models (default on).
   */
  autoModels?: boolean;

  activeProviders?: string[];
  activeOcrProviders?: string[];
  providerModelsMap?: Record<string, Record<string, ModelEntry[]>>;

  /** AUDIT-R1/F16: inset on each edge, as a percentage of the box's shorter side (0 = none)… */
  textBoxPaddingPercent?: number;
  /** …raised to at least this many px (0 = no floor; at most a quarter of the box)… */
  textBoxPaddingMinPx?: number;
  /** …capped at this many px (0 = none). */
  textBoxPaddingMaxPx?: number;
  /** Percent of what remains that text may use (100 = all of it). */
  textBoxSafetyPercent?: number;
  /** Global cleanup reconstruction mode; see `utils/cleanupModes`. */
  cleanupMode?: string;
  /** Global OCR grouping threshold, in characters of white space. */
  ocrMergeThreshold?: number;
  /** E2: set tilted text at its angle on OCR (default on); redo OCR to apply to a page. */
  ocrTextAngle?: boolean;
  /** Cleanup erases the outline or glow round lettering on art (default on). */
  cleanupHaloGrow?: boolean;
  /** Translation asks the model for `refused` + `refusalReason` on every line. Global, off by default. */
  refusalFields?: boolean;
  /** Vision QA judges a sheet of region crops instead of the whole page. Global, off by default. */
  qaVisionCrops?: boolean;
  /** With crops on, a region that can't be cropped is skipped and flagged for review. */
  qaSkipUncroppable?: boolean;
  /** Model IDs typed in rather than picked; replaced via PUT /api/settings/custom-models. */
  customModels?: CustomModel[];
}
