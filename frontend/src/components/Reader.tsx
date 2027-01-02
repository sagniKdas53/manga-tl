import React, { useState, useEffect, useRef, useCallback } from "react";
import { useNavigate, useParams } from "react-router-dom";
import type {
  User,
  Chapter,
  Page,
  Panel,
  OcrRegion,
  Conversation,
  Layer,
  LayerElement,
  Series,
} from "../types";
import {
  safeFetch,
  toSlug,
  formatCost,
  layerCosts,
  type LayerCostMeta,
} from "../utils";
import { ensureFontsLoaded } from "../utils/fitText";
import { loadOriginalImage, toReaderUrl } from "../utils/readerImage";
import { paintLayerMask } from "../utils/maskPaint";
import { elementFit } from "../utils/elementFit";
import {
  collisionsByRegion,
  drawnTexts,
  elementLineBoxes,
  type MeasureText,
} from "../utils/textCollisions";
import { tooSmallRegions } from "../utils/textLegibility";
import { ocrFragmentLabel, ocrFragmentsOf } from "../utils/ocrFragments";
import { isGroupLayer, isLayerShown } from "../utils/layerTree";
import type { LayerActions, LayerHistory } from "./LayerPanelMenus";
import { useFontsVersion } from "../hooks/useFontsVersion";
import { fontFamilyList, STROKE_WIDTH_RATIO } from "@manga-library/page-scene";
import {
  CLEANUP_PRESERVE_ASPECT_RATIO,
  isInpaintingLayer,
  isPatchElement,
  fetchSceneAsset,
  paintedPatches,
  loadSceneAssetUrl,
  isUnpatchedSoundEffect,
  usePatchImageUrls,
  patchesFollowingText,
} from "../utils/inpainting";
import type { MergePreview } from "./ReaderIssues";
import InpaintingSession, { type PatchListItem } from "./InpaintingEditor";
import {
  regionIssues,
  translationElementByRegion,
  type IssueAction,
  type RegionIssue,
} from "../utils/regionIssues";
import {
  redoJobSettled,
  redoOutcomeNotice,
  type RedoJobUpdate,
} from "../utils/redoOutcome";
import type { PendingRedo, RedoOptions } from "../utils/retryAvailability";
import { waitForRedoJob, type RedoWaitResult } from "../utils/redoWait";
import { announceReviewChange } from "../utils/reviewEvents";
import {
  DEFAULT_TEXT_BOX_GEOMETRY,
  type TextBoxGeometry,
} from "../utils/textFitBox";
import { usePersistedState } from "../hooks/usePersistedState";
import ConfirmModal from "./ConfirmModal";
import InfoModal from "./InfoModal";
import ReaderTopNav from "./ReaderTopNav";
import ReaderLeftSidebar from "./ReaderLeftSidebar";
import ReaderRightSidebar from "./ReaderRightSidebar";
import {
  type Point,
  type Polygon,
  polygonBBox,
  polygonCentroid,
  rectToPolygon,
  ellipseToPolygon,
  rotatePolygon,
  normalizeDegrees,
  translatePolygon,
  unrotatedBox,
  isVertexMoveValid,
  isRotationValid,
  isRectOutline,
  resizeRectFromCorner,
} from "../utils/polygonUtils";
import JSZip from "jszip";
import { useNotifications } from "./useNotifications";
import { useStableCallbacks } from "../hooks/useStableCallbacks";
import { useReviewTally } from "../hooks/useReviewTally";
import { useToast } from "./ToastContext";
import CircularProgress from "@mui/material/CircularProgress";

interface ReaderProps {
  user: User;
  selectedSeries: Series | null;
  selectedChapter: Chapter | null;
  chapters: Chapter[];
  pages: Page[];
  theme: "light" | "dark";
  setPages?: React.Dispatch<React.SetStateAction<Page[]>>;
  /** Total page count on the server — `pages.length` is only what's loaded so far. */
  pagesTotalCount?: number;
  /**
   * Fetches whichever batch holds the given 0-based page *position* (position 41 is page 42
   * of the chapter), if not already loaded. Which batch that is depends on the gallery's sort
   * direction; App.tsx owns that translation.
   */
  ensurePageLoaded?: (position: number) => void;
  /** Refetches the loaded page batches in place — used after a mutation. */
  refreshPages?: () => Promise<void>;
}

/** A single renderable item in the reader — either a conversation group or a standalone region. */
/**
 * Cached page details. Sized so ordinary back-and-forth reading stays a cache hit while a long
 * chapter cannot accumulate every page's overlays; the payloads are small JSON.
 */
const MAX_CACHED_PAGE_DETAILS = 15;

interface PageDetails {
  panels: Panel[];
  ocrRegions: OcrRegion[];
  conversations: Conversation[];
  layers: { layer: Layer; elements: LayerElement[] }[];
  /** Original pixel dimensions; null on rows written before these were captured. */
  imageWidth: number | null;
  imageHeight: number | null;
}

interface RenderItem {
  id: string;
  isConversation: boolean;
  regions: OcrRegion[];
  bboxX: number;
  bboxY: number;
  bboxW: number;
  bboxH: number;
  approved: boolean;
  sceneType: string;
  /** Only present for standalone regions */
  originalRegion?: OcrRegion;
  /** Only present for conversation items */
  conversationData?: Omit<Conversation, "regions"> & {
    regions: OcrRegion[];
    bboxX: number;
    bboxY: number;
    bboxW: number;
    bboxH: number;
    approved: boolean;
  };
  /** Set when item is a layer element */
  isLayerElement?: boolean;
}

/** How long the page must be left alone before pending element edits are saved. */
const AUTOSAVE_IDLE_MS = 30_000;

/**
 * One undo/redo step: the element's state to restore. Tracker R7: `op: "delete"` marks a deleted
 * patch — on the undo stack, undoing re-creates it; on the redo stack, redoing deletes it again.
 * #237: `with` holds other elements the same step changed (a region's patches hidden with its
 * text), restored together.
 */
type UndoEntry = LayerElement & { op?: "delete"; with?: LayerElement[] };

/** F4: one id for the requests of one layer action, so the server records them as one step. */
const newLayerOpBatch = () =>
  typeof crypto !== "undefined" && "randomUUID" in crypto
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`;

/** A step's own element, without the step fields, and its companions. */
function splitStep(step: UndoEntry): [LayerElement, LayerElement[]] {
  const element: UndoEntry = { ...step };
  delete element.op;
  delete element.with;
  return [element, step.with ?? []];
}

type SelectedItemType =
  | (RenderItem & Partial<Omit<LayerElement, keyof RenderItem>>)
  | (LayerElement & Partial<Omit<RenderItem, keyof LayerElement>>)
  | null;

/** The inspector's selection for one OCR region on its own, as the review list opens it. */
function regionSelection(r: OcrRegion): SelectedItemType {
  return {
    id: `region-${r.id}`,
    isConversation: false,
    regions: [r],
    bboxX: r.bboxX,
    bboxY: r.bboxY,
    bboxW: r.bboxW,
    bboxH: r.bboxH,
    approved: r.approved === true,
    sceneType: "speech",
    originalRegion: r,
  };
}

/**
 * The selection to keep when the open page is re-read in place (a job finished for it): a
 * selected region that a redo is still waiting on, rebound to its fresh row, so the wait stays on
 * screen when another tab's job finishes on the same page. Anything else is dropped as before.
 */
function selectionAfterReload(
  prev: SelectedItemType,
  waitingOn: (regionId: string) => boolean,
  regions?: OcrRegion[],
): SelectedItemType {
  const id =
    typeof prev?.id === "string" && prev.id.startsWith("region-")
      ? prev.id.slice("region-".length)
      : null;
  if (!id || !waitingOn(id)) return null;
  // No fresh copy yet: hold the selection as it is until one arrives.
  if (!regions) return prev;
  const fresh = regions.find((r) => r.id === id);
  return fresh ? regionSelection(fresh) : null;
}

/**
 * "gone": the server has no such element any more (404) -- its layer or the element itself was
 * deleted -- so saving it again can never work.
 */
type SaveOutcome = "saved" | "failed" | "gone";

/** Saves one element; resolves to whether the server took it (a failure is reported here). */
async function saveElementChanges(
  ...args: Parameters<typeof saveElement>
): Promise<boolean> {
  return (await saveElement(...args)) === "saved";
}

/** Saves one element and says how it went; a failure or a gone element is reported here. */
async function saveElement(
  element: LayerElement,
  showAlert: boolean = true,
  token: string,
  showToast: (message: string, type?: "success" | "error" | "info") => void,
  showError: (
    message: string,
    options?: { action?: { label: string; onClick: () => void } },
  ) => void,
  // For saves started as the tab closes, which the browser would otherwise cancel.
  keepalive: boolean = false,
): Promise<SaveOutcome> {
  try {
    const res = await safeFetch(`/api/layer-elements/${element.id}`, {
      method: "PUT",
      keepalive,
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        text: element.text,
        font: element.font,
        size: element.size,
        autoSize: element.autoSize,
        maxWidth: element.maxWidth,
        maxHeight: element.maxHeight,
        wordWrap: element.wordWrap,
        rotation: element.rotation,
        x: element.x,
        y: element.y,
        visible: element.visible,
        overflow: element.overflow,
        backgroundColor: element.backgroundColor,
        textColor: element.textColor,
        fontWeight: element.fontWeight || "normal",
        fontStyle: element.fontStyle || "normal",
        boxShape: element.boxShape,
        maskPolygon: element.maskPolygon,
        // Always sent for a patch: the server keeps a value it is not given, so omitting an
        // opacity that went back to "unset" (opaque) by Undo would leave the export faded.
        ...(element.cleanupRef
          ? {
              opacity: element.opacity ?? 1,
              hiddenWithText: element.hiddenWithText === true,
            }
          : {}),
      }),
    });

    // No Retry here: every retry would 404 again. A queued edit that met this was retried on
    // each flush, one error toast at a time, and held a layer undo back for good (#264).
    if (res.status === 404) {
      showError("An edit was not saved: its text was deleted first.");
      return "gone";
    }
    if (!res.ok) {
      throw new Error("Failed to update element on server");
    }

    if (showAlert) {
      showToast("Element updated successfully!", "success");
    }
    return "saved";
  } catch (err) {
    console.error(err);
    showError("Error updating element on server.", {
      action: {
        label: "Retry",
        onClick: () =>
          saveElementChanges(element, showAlert, token, showToast, showError),
      },
    });
    return "failed";
  }
}

/**
 * An OCR layer is working state and never belongs in a deliverable.
 *
 * The exports used to decide this from `cleanScanlationView` — the on-screen overlay toggle — so
 * whether a downloaded PNG carried the source-text boxes depended on how the reader happened to be
 * configured when the button was pressed. With the toggle off, an export came out with the OCR
 * boxes and their backdrops painted over the finished translation.
 *
 * A view setting must not decide what lands in a file. The backend render has always been right
 * here: `render.py` draws only `translation` and `sfx` layers, whatever the reader is showing, so
 * the rendered PNG and the chapter ZIP were already clean and only the frontend's own exports
 * disagreed. This is that same rule, stated once for both of them.
 *
 * The layer is still drawn on screen — the toggle keeps its job there, and
 * `manuallyShownOcrLayers` still reveals a hidden one in the reader. Neither reaches an export.
 */
const EXPORTABLE_LAYER_TYPES = new Set(["translation", "sfx", "mask"]);

const isExportableLayer = (layer: Layer): boolean =>
  EXPORTABLE_LAYER_TYPES.has((layer.type || "").toLowerCase());

export const Reader: React.FC<ReaderProps> = ({
  user,
  selectedSeries,
  selectedChapter,
  chapters,
  pages,
  setPages,
  theme,
  pagesTotalCount = 0,
  ensurePageLoaded,
  refreshPages,
}) => {
  const navigate = useNavigate();
  const { pageNumber } = useParams<{ pageNumber: string }>();
  // The chapter's true page count once known. `pages.length` alone is wrong two ways: it's
  // only what's been fetched so far, and — since `ensurePageLoaded` can land a sparse,
  // non-contiguous batch when jumping straight to an unloaded page — a loaded page's own
  // `pageNumber` need not equal how many pages are loaded. The floor is "the highest page
  // number seen so far must exist," which degrades gracefully before the server has told us
  // the real total (fresh mount, or a caller that doesn't wire pagination at all).
  const totalPageCount =
    pagesTotalCount ||
    (pages.length > 0 ? Math.max(...pages.map((p) => p.pageNumber)) : 0);

  // Suppress unused warning for theme prop
  if (theme) {
    // theme-dependent checks
  }

  const fetchPages = useCallback(async () => {
    if (!setPages || !selectedChapter || !refreshPages) return;
    try {
      await refreshPages();
    } catch (e) {
      console.error("Failed to fetch pages:", e);
    }
  }, [selectedChapter, setPages, refreshPages]);

  const curPageNum = parseInt(pageNumber || "1");
  const selectedPage = pages.find((p) => p.pageNumber === curPageNum);

  // The reader serves a stored WebP variant from a public, long-cached endpoint, so a plain
  // `<img src>` works again. That matters beyond the bytes: the fetch-to-blob path this replaces
  // (02d9185, needed while the endpoint was authenticated) gave up progressive decoding and the
  // browser's own request prioritisation, and could not be cached by the HTTP cache at all.
  const pageImageSrc = selectedPage ? toReaderUrl(selectedPage.url) : undefined;
  const [pageImageError, setPageImageError] = useState(false);
  // Gates the overlay: coordinates are meaningless until the page they annotate is on screen.
  const [isImageLoaded, setIsImageLoaded] = useState(false);
  /** How many pages ahead to warm. 0 disables prefetching entirely. */
  const [prefetchAhead, setPrefetchAhead] = usePersistedState<number>(
    "manga_prefetch_ahead",
    3,
    {
      deserialize: (saved) => {
        const parsed = parseInt(saved, 10);
        return Number.isFinite(parsed) ? Math.min(Math.max(parsed, 0), 10) : 3;
      },
    },
  );

  /**
   * Warms the HTTP cache for pages the reader is about to want.
   *
   * Three rules, all of them things the previous bidirectional ±2 window got wrong:
   *
   * 1. **Wait for the current page.** Prefetching starts only once the displayed image has
   *    loaded. The old window fired immediately on navigation, which is what produced the
   *    measured startup storm — five images issued within 25 ms, and an image p95 of 2482 ms
   *    against a p50 of 706 ms. Those five requests were competing with the one the reader was
   *    actually waiting for.
   * 2. **Forward-biased.** Reading is overwhelmingly one-directional, so spend the budget ahead
   *    and keep just one page behind for a quick back-step.
   * 3. **Low priority.** `fetchPriority="low"` tells the browser these lose to anything the user
   *    is waiting on, which the blob-fetch path could never express.
   *
   * No bookkeeping: the reader endpoint is public and `immutable`-cached for a year, so a page
   * already fetched costs nothing to "prefetch" again and the browser dedupes in-flight requests
   * to the same URL on its own.
   */
  useEffect(() => {
    if (!isImageLoaded || prefetchAhead <= 0 || !selectedPage) return;
    const idx = pages.findIndex((p) => p.id === selectedPage.id);
    if (idx === -1) return;

    const ahead = pages.slice(idx + 1, idx + 1 + prefetchAhead);
    const behind = idx > 0 ? [pages[idx - 1]] : [];

    for (const p of [...ahead, ...behind]) {
      const img = new Image();
      img.fetchPriority = "low";
      img.src = toReaderUrl(p.url) ?? p.url;
    }
  }, [isImageLoaded, selectedPage, pages, prefetchAhead]);

  // Reset on page change during render rather than in an effect: an effect would let one frame
  // paint with the previous page's loaded/error state, which is exactly the stale overlay the
  // visibility gate below exists to prevent.
  const [renderedSrc, setRenderedSrc] = useState(pageImageSrc);
  if (renderedSrc !== pageImageSrc) {
    setRenderedSrc(pageImageSrc);
    setPageImageError(false);
    setIsImageLoaded(false);
  }

  // Reader States
  const [panels, setPanels] = useState<Panel[]>([]);
  const [ocrRegions, setOcrRegions] = useState<OcrRegion[]>([]);
  const [imageDims, setImageDims] = useState({ w: 800, h: 1200 });
  // True once the server has told us the original size, which makes the displayed image's
  // naturalWidth irrelevant. Kept in a ref because handleImgLoad reads it outside React's flow.
  const hasAuthoritativeDims = useRef(false);

  /**
   * Overlay coordinates — OCR boxes, panels, mask polygons — are stored in the *original* image's
   * pixel space, and the SVG viewBox has to match. Deriving that from the rendered `<img>` is only
   * correct while the bytes on screen are the original: serve a downscaled reading variant and
   * every overlay shifts by the scale factor, while anything drawn or dragged is clamped to, and
   * persisted in, the wrong space. So prefer the dimensions the API reports.
   */
  const setImageDimsFromSource = useCallback(
    (w?: number | null, h?: number | null) => {
      if (typeof w === "number" && typeof h === "number" && w > 0 && h > 0) {
        hasAuthoritativeDims.current = true;
        setImageDims({ w, h });
      } else {
        // Older rows have no recorded size until the backfill reaches them; fall back to the
        // rendered image, which is what this component did unconditionally before.
        hasAuthoritativeDims.current = false;
      }
    },
    [],
  );
  const [showPanels, setShowPanels] = usePersistedState(
    "manga_show_panels",
    true,
  );
  const [showOcr, setShowOcr] = usePersistedState("manga_show_ocr", true);
  // #243: draw each region's OCR pieces under Show debug, to tell a detection miss from a
  // grouping miss.
  const [showOcrFragments, setShowOcrFragments] = usePersistedState(
    "manga_show_ocr_fragments",
    false,
  );
  const [showTranslations] = useState(false);
  const [showLeftSidebar, setShowLeftSidebar] = usePersistedState(
    "manga_show_left_sidebar",
    true,
  );
  const [showRightSidebar, setShowRightSidebar] = usePersistedState(
    "manga_show_right_sidebar",
    true,
  );
  const [isLoadingPageDetails, setIsLoadingPageDetails] = useState(false);
  const [loadedImageId, setLoadedImageId] = useState<string | null>(null);
  /**
   * Details cache, LRU by Map insertion order.
   *
   * Was a hard "evict anything outside the current +/-2 window", which meant stepping four pages
   * forward and back re-fetched everything -- the measured 1.75x refetch rate on page details.
   * A modest LRU covers ordinary back-and-forth reading instead. Entries are small JSON; the
   * images they describe are cached by the browser, not here.
   *
   * Keyed by page id, and also read by image id at the call site, so both are looked up.
   */
  const pageDetailsCache = useRef<Map<string, PageDetails>>(new Map());
  const prefetchQueue = useRef<Set<string>>(new Set());

  /** Re-inserting moves a key to the end of Map insertion order, which is what makes it an LRU. */
  const touchDetailsCache = useCallback((key: string) => {
    const entry = pageDetailsCache.current.get(key);
    if (entry) {
      pageDetailsCache.current.delete(key);
      pageDetailsCache.current.set(key, entry);
    }
  }, []);

  const readDetailsCache = useCallback(
    (key: string): PageDetails | undefined => {
      touchDetailsCache(key);
      return pageDetailsCache.current.get(key);
    },
    [touchDetailsCache],
  );

  const writeDetailsCache = useCallback((key: string, value: PageDetails) => {
    pageDetailsCache.current.delete(key);
    pageDetailsCache.current.set(key, value);
    while (pageDetailsCache.current.size > MAX_CACHED_PAGE_DETAILS) {
      // Map iteration is insertion order, so the first key is the least recently used.
      const oldest = pageDetailsCache.current.keys().next();
      if (oldest.done) break;
      pageDetailsCache.current.delete(oldest.value);
    }
  }, []);
  // Bumped whenever the details cache is invalidated (e.g. a job completed for
  // the open page). Requests started before the bump are stale: they must not
  // repopulate the cache nor mark the page as loaded, otherwise an invalidation
  // that lands while a fetch is in flight is silently lost.
  const cacheEpochRef = useRef(0);
  const [cacheEpoch, setCacheEpoch] = useState(0);

  // AUDIT-F16: the fitted rectangle's inset, from global settings rather than a literal: padding
  // as a percentage of each box (capped at a max px) and a safety share. Starts at the default
  // the export uses, so the reader never briefly fits to a different box while this loads.
  const [textBoxGeometry, setTextBoxGeometry] = useState<TextBoxGeometry>(
    DEFAULT_TEXT_BOX_GEOMETRY,
  );
  useEffect(() => {
    let cancelled = false;
    void safeFetch("/api/settings", {
      headers: { Authorization: `Bearer ${user.token}` },
    })
      .then((res) => (res.ok ? res.json() : null))
      .then((data) => {
        if (cancelled || !data) return;
        const d = DEFAULT_TEXT_BOX_GEOMETRY;
        setTextBoxGeometry({
          paddingPercent: Number(
            data.textBoxPaddingPercent ?? d.paddingPercent,
          ),
          paddingMinPx: Number(data.textBoxPaddingMinPx ?? d.paddingMinPx),
          paddingMaxPx: Number(data.textBoxPaddingMaxPx ?? d.paddingMaxPx),
          safetyPercent: Number(data.textBoxSafetyPercent ?? d.safetyPercent),
        });
      })
      .catch(() => {
        // Keep the default. Fitting to the historical rectangle is right either way; it is only
        // the *tuning* that is unavailable, and a reader that refuses to typeset is worse.
      });
    return () => {
      cancelled = true;
    };
  }, [user.token]);
  // Page id of the most recent request made by the page-details effect, so a
  // late response for a page we already navigated away from is discarded.
  const requestedPageIdRef = useRef<string | null>(null);
  // The page whose details are on screen, so a re-read of that same page can keep the selection.
  const shownPageIdRef = useRef<string | null>(null);
  const [zoom, setZoom] = usePersistedState("manga_zoom", 1.0);

  // Phase 4 Layer System states
  const [layers, setLayers] = useState<
    { layer: Layer; elements: LayerElement[] }[]
  >([]);
  const [activeLayerId, setActiveLayerId] = useState<string | null>(null);
  // The mask editor: text and OCR hidden, patch masks tinted, a brush over the page. Held as the
  // page it was opened on, so moving to another page closes it.
  const [inpaintingPageId, setInpaintingPageId] = useState<string | null>(null);
  // Where the editor's two halves mount: over the page image, and in the right sidebar's slot.
  const [inpaintingCanvasHost, setInpaintingCanvasHost] =
    useState<HTMLDivElement | null>(null);
  const [inpaintingPanelHost, setInpaintingPanelHost] =
    useState<HTMLDivElement | null>(null);
  const [highlightedPatchId, setHighlightedPatchId] = useState<string | null>(
    null,
  );
  const [cleanScanlationView, setCleanScanlationView] = usePersistedState(
    "manga_clean_view",
    false,
  );
  const [manuallyShownOcrLayers, setManuallyShownOcrLayers] = useState<
    Set<string>
  >(new Set());
  const [undoStack, setUndoStack] = useState<UndoEntry[]>([]);
  const [redoStack, setRedoStack] = useState<UndoEntry[]>([]);
  // F4 (#178): the server's layer history (what the layer Undo and Redo buttons would do).
  const [layerHistory, setLayerHistory] = useState<LayerHistory | null>(null);
  // Set by a layer undo or redo: once the page's layers reload, element undo steps whose element
  // the layer step removed are dropped (they would only fail).
  const pruneElementUndoRef = useRef(false);
  // Re-reads the layer history; the handlers defined before it call it through this ref after a
  // recorded layer action settles on the server.
  const refreshLayerHistoryRef = useRef<() => void>(() => {});

  // Conversation and Layout enhancements
  const [groupByConversation, setGroupByConversation] = usePersistedState(
    "manga_group_by_conversation",
    true,
  );
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [selectedItem, setSelectedItem] = useState<SelectedItemType>(null);
  const [fitMode, setFitMode] = usePersistedState<"page" | "width" | "height">(
    "manga_fit_mode",
    "page",
    {
      deserialize: (saved) =>
        saved === "page" || saved === "width" || saved === "height"
          ? saved
          : "page",
    },
  );
  const [isRedoingPageOcr, setIsRedoingPageOcr] = useState(false);
  const [isRedoingPageTranslation, setIsRedoingPageTranslation] =
    useState(false);

  // Pan & Drag States
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [isDraggingCanvas, setIsDraggingCanvas] = useState(false);
  // While a pan drag is under way the page moves by writing its transform straight to the
  // wrapper, once per frame, and `pan` is committed when the drag ends. Setting state on every
  // move re-rendered the whole Reader, sidebars and overlays included, about 100 ms per move in
  // a dev build (measured 2026-10-04), so the page lagged behind the pointer.
  const canvasWrapperRef = useRef<HTMLDivElement>(null);
  const livePanRef = useRef<{ x: number; y: number } | null>(null);
  const panFrameRef = useRef<number | null>(null);
  /** 'none' = normal read mode, 'drag' = move element, 'reshape' = vertex editing */
  const [interactionMode, setInteractionMode] = useState<
    "none" | "drag" | "reshape"
  >("none");
  /** Reshape: corners move freely (bending the outline) instead of resizing the box. */
  const [freeShapeCorners, setFreeShapeCorners] = useState(false);
  const dragStart = useRef({ x: 0, y: 0 });
  const [draggedElement, setDraggedElement] = useState<{
    id: string;
    type: "move" | "resize";
    startX: number;
    startY: number;
    startElX: number;
    startElY: number;
    startElW: number;
    startElH: number;
    /** Polygon vertices at drag start (for polygon-shaped elements) */
    startPolygon: Polygon | null;
  } | null>(null);

  /** Tracks a single polygon vertex being dragged in reshape mode */
  const [draggedVertex, setDraggedVertex] = useState<{
    elementId: string;
    vertexIndex: number;
    startMouseX: number;
    startMouseY: number;
    originalPolygon: Polygon;
    originalX: number;
    originalY: number;
    /** The box as stored, null included: Undo writes these back as they were. */
    originalW: number | null;
    originalH: number | null;
    /** The element's angle: the outline is measured along it (#179). */
    rotation: number;
    /** A rectangular box's four corners: the drag resizes the rectangle, opposite corner held. */
    rectMode: boolean;
  } | null>(null);

  /** Tracks the rotation handle being dragged in reshape mode */
  const [rotationDrag, setRotationDrag] = useState<{
    elementId: string;
    startAngleDeg: number;
    originalPolygon: Polygon;
    centroid: Point;
    originalX: number;
    originalY: number;
    originalW: number;
    originalH: number;
    originalRotation: number;
  } | null>(null);

  /** Minimum polygon area in square SVG-coord pixels (~36px font, 2 chars) */
  const MIN_POLYGON_AREA = 1296;
  /** Shortest side a rectangular box can be resized to from a corner (√ of the area above). */
  const MIN_RECT_SIDE = 36;

  // Touch & Zoom enhancements
  // Detected once at component initialization — never changes after mount
  const isTouchScreen =
    "ontouchstart" in window || navigator.maxTouchPoints > 0;

  const canvasAreaRef = useRef<HTMLDivElement>(null);
  const touchStartDist = useRef<number | null>(null);
  const touchStartZoom = useRef<number>(1.0);
  const initialTouchPos = useRef({ x: 0, y: 0 });
  const hasMoved = useRef(false);

  const { subscribe } = useNotifications();
  const { showToast, showError, showInfo: showActionInfo } = useToast();

  const [dirtyElements, setDirtyElements] = useState<Set<string>>(new Set());
  // Element edits wait here, newest copy per element, until the page has been left alone for
  // AUTOSAVE_IDLE_MS, or the user saves, exports, turns the page or closes the tab. Each save
  // used to go out 1.5 s after the edit, so one editing session advanced a page's revision twenty
  // times (user review, 2026-10-02).
  const pendingSavesRef = useRef<
    Map<string, { element: LayerElement; pageId: string | null }>
  >(new Map());
  const autoSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  /**
   * Ask the backend to render the page now (`POST /pages/{id}/render`), so a saved edit reaches
   * Export and the reader without the render debounce and the worker queue.
   */
  const requestRenderNow = useCallback(
    (pageId: string, keepalive: boolean = false) =>
      safeFetch(`/api/pages/${pageId}/render`, {
        method: "POST",
        keepalive,
        headers: { Authorization: `Bearer ${user.token}` },
      }),
    [user.token],
  );

  // The newest regions, for a save that finishes after they were replaced.
  const ocrRegionsRef = useRef(ocrRegions);
  useEffect(() => {
    ocrRegionsRef.current = ocrRegions;
  }, [ocrRegions]);

  /** Re-reads the QA verdicts of a page's regions, leaving everything else on screen as it is. */
  const refreshRegionVerdicts = useCallback(
    async (pageId: string) => {
      try {
        const res = await safeFetch(`/api/pages/${pageId}`, {
          headers: { Authorization: `Bearer ${user.token}` },
        });
        if (!res.ok) return;
        const data = await res.json();
        const fresh = new Map<string, OcrRegion>(
          ((data.ocrRegions || []) as OcrRegion[]).map((r) => [r.id, r]),
        );
        // Regions of another page, after a page turn, have other ids and are left alone.
        setOcrRegions((prev) =>
          prev.map((r) => {
            const next = fresh.get(r.id);
            return next && next.qaStatus !== r.qaStatus
              ? { ...r, qaStatus: next.qaStatus, qaFeedback: next.qaFeedback }
              : r;
          }),
        );
      } catch (err) {
        console.error("Could not re-read region verdicts", err);
      }
    },
    [user.token],
  );

  /**
   * "Keep as is" holds only for the text as it was drawn: the server drops it when a save changes
   * the words, font, size or box. After saving `elements` of `pageId`, re-read the verdicts of the
   * kept regions among them, so a new overflow shows up now rather than after a reopen.
   */
  const recheckKeptRegions = useCallback(
    (elements: LayerElement[], pageId: string | null) => {
      if (!pageId) return;
      const kept = new Set(
        ocrRegionsRef.current
          .filter((r) => r.qaStatus === "layout_accepted")
          .map((r) => r.id),
      );
      if (elements.some((el) => el.regionId && kept.has(el.regionId))) {
        void refreshRegionVerdicts(pageId);
      }
    },
    [refreshRegionVerdicts],
  );

  /**
   * Saves every pending element edit, then renders the pages they belong to. An edit whose save
   * failed stays pending and dirty (unless a newer edit of it is already waiting), so the next
   * flush tries it again and Export still sees unsaved work. An edit of an element the server no
   * longer has is dropped (#264).
   */
  const flushQueuedSaves = useCallback(
    async (keepalive: boolean = false): Promise<void> => {
      if (autoSaveTimerRef.current) {
        clearTimeout(autoSaveTimerRef.current);
        autoSaveTimerRef.current = null;
      }
      const batch = [...pendingSavesRef.current.values()];
      pendingSavesRef.current.clear();
      if (batch.length === 0) return;
      const results = await Promise.all(
        batch.map(({ element }) =>
          saveElement(
            element,
            false,
            user.token,
            showToast,
            showError,
            keepalive,
          ),
        ),
      );
      const saved = new Set<string>();
      const settled = new Set<string>();
      batch.forEach((entry, index) => {
        if (results[index] === "saved") {
          saved.add(entry.element.id);
          settled.add(entry.element.id);
        } else if (results[index] === "gone") {
          settled.add(entry.element.id);
        } else if (!pendingSavesRef.current.has(entry.element.id)) {
          pendingSavesRef.current.set(entry.element.id, entry);
        }
      });
      setDirtyElements((prev) => {
        const next = new Set([...prev].filter((id) => !settled.has(id)));
        return next.size === prev.size ? prev : next;
      });
      const savedPages = new Set(
        batch
          .filter((entry) => saved.has(entry.element.id))
          .map((entry) => entry.pageId),
      );
      for (const pageId of savedPages) {
        if (pageId) {
          requestRenderNow(pageId, keepalive).catch((err) =>
            console.error("Render request failed for page", pageId, err),
          );
        }
      }
      for (const pageId of savedPages) {
        recheckKeptRegions(
          batch
            .filter((e) => e.pageId === pageId && saved.has(e.element.id))
            .map((e) => e.element),
          pageId,
        );
      }
    },
    [user.token, showToast, showError, requestRenderNow, recheckKeptRegions],
  );

  // Flushes still waiting on their saves. A flush empties the queue before its saves finish, and a
  // failed save goes back in only when they do, so a layer undo waits for these first (#254).
  const inFlightFlushesRef = useRef<Set<Promise<void>>>(new Set());

  const flushPendingSaves = useCallback(
    (keepalive: boolean = false): Promise<void> => {
      const run = flushQueuedSaves(keepalive);
      inFlightFlushesRef.current.add(run);
      const done = () => {
        inFlightFlushesRef.current.delete(run);
      };
      run.then(done, done);
      return run;
    },
    [flushQueuedSaves],
  );

  /** Waits until every flush started so far has finished, failed saves back in the queue. */
  const awaitInFlightSaves = useCallback(async () => {
    while (inFlightFlushesRef.current.size > 0) {
      await Promise.allSettled([...inFlightFlushesRef.current]);
    }
  }, []);

  /**
   * Saves every pending text edit, waiting on saves already on their way, before a layer action
   * the server replays as a whole: a layer undo or redo, a layer delete, a merge. Resolves false,
   * and says so, while an edit still will not save -- retried after the action, it would land on
   * rows the action had replaced, or 404 for good once its layer was gone (#254, #264).
   */
  const savePendingEditsFirst = useCallback(
    async (action: string): Promise<boolean> => {
      await awaitInFlightSaves();
      await flushPendingSaves();
      if (pendingSavesRef.current.size === 0) return true;
      showError(
        `Could not ${action}: an edit is still unsaved. Save it first, then try again.`,
      );
      return false;
    },
    [awaitInFlightSaves, flushPendingSaves, showError],
  );

  /** Forgets the pending edit of an element that was just deleted: there is nothing to save it to. */
  const dropPendingEdit = useCallback((elementId: string) => {
    pendingSavesRef.current.delete(elementId);
    setDirtyElements((prev) => {
      if (!prev.has(elementId)) return prev;
      const next = new Set(prev);
      next.delete(elementId);
      return next;
    });
  }, []);

  // The page-change and tab-close handlers call the newest flush through this, so they
  // fire on those events alone, not whenever a dependency of the flush changes identity.
  const flushPendingSavesRef = useRef(flushPendingSaves);
  useEffect(() => {
    flushPendingSavesRef.current = flushPendingSaves;
  }, [flushPendingSaves]);

  // Turning the page or leaving the reader saves what is pending.
  const openPageId = selectedPage?.id;
  useEffect(() => {
    return () => {
      void flushPendingSavesRef.current();
    };
  }, [openPageId]);

  // Deselecting an element -- the inspector's Deselect, a click elsewhere, or picking another --
  // saves its pending edits there and then, like Ctrl+S (user review, 2026-10-02: on page 30 the
  // edits sat unsaved after Deselect until Export asked about them).
  const selectedId = selectedItem?.id;
  useEffect(() => {
    if (!selectedId) return;
    // The map itself is never replaced, only its entries.
    const pending = pendingSavesRef.current;
    return () => {
      if (pending.has(selectedId)) {
        void flushPendingSavesRef.current();
      }
    };
  }, [selectedId]);

  // Closing the tab with edits still waiting asks first, and starts saving them.
  useEffect(() => {
    const handleBeforeUnload = (event: BeforeUnloadEvent) => {
      if (pendingSavesRef.current.size === 0) return;
      void flushPendingSavesRef.current(true);
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  }, []);

  // Listen for job_update events and drop the cache for whichever page the job touched.
  //
  // AUDIT-F17. This used to do two things wrong, and both of them looked like "SSE is broken":
  //
  //   1. It matched an allow-list of four job types, so `qa` — the last stage to touch a page,
  //      which rewrites text and hides rejected elements — left the reader showing pre-QA output.
  //      An allow-list is the wrong shape here: it silently goes stale every time a job type is
  //      added, which is how `qa`, `qa-re-ocr`, `render` and `layout` came to be missing. Every
  //      pipeline stage mutates something the reader draws, so any completion invalidates.
  //   2. It ignored completions for every page but the open one, so a page the reader was about
  //      to turn to kept whatever the prefetch had already cached — the reported "pages other
  //      than the open one have layer updates [that] are not fetched".
  //
  // Bumping the epoch is what makes this safe: `fetchPageDetails` refuses to write its result
  // into the cache if the epoch moved while it was in flight, so an in-flight prefetch for the
  // page that just changed cannot repopulate what we are clearing.
  useEffect(() => {
    return subscribe((event) => {
      if (event.type !== "job_update") return;
      let data: {
        status?: string;
        pageId?: string;
        imageId?: string;
        type?: string;
        error?: string;
      };
      try {
        data = JSON.parse(event.data);
      } catch (e) {
        console.error("Failed to parse job_update in Reader", e);
        return;
      }

      // A job carries an imageId always and a pageId only sometimes, so resolve both against the
      // chapter's page list before deciding what to invalidate.
      const page =
        pages.find((p) => p.id === data.pageId || p.imageId === data.imageId) ??
        (selectedPage &&
        (selectedPage.id === data.pageId ||
          selectedPage.imageId === data.imageId)
          ? selectedPage
          : null);
      if (!page) return;
      const isOpenPage = selectedPage?.id === page.id;

      if (data.status === "FAILED") {
        if (isOpenPage) {
          showToast(`Job failed: ${data.error || "Unknown error"}`, "error");
        }
        return;
      }
      // NEEDS_REVIEW is a finished run that left work for a person: reload it like a completion.
      if (data.status !== "COMPLETED" && data.status !== "NEEDS_REVIEW") return;

      pageDetailsCache.current.delete(page.id);
      pageDetailsCache.current.delete(page.imageId);
      prefetchQueue.current.delete(page.id);
      cacheEpochRef.current += 1;

      // A render changes no layer, and on the open page it is usually the user's own edit coming
      // back: reloading for it threw away the selection and anything not yet saved.
      const reloadOpenPage = isOpenPage && data.type !== "render";
      const refresh = () => {
        setCacheEpoch(cacheEpochRef.current);
        // Only the open page is re-read on screen; a background page is simply dropped from the
        // cache, so the next navigation or prefetch pass picks up the new layers.
        if (reloadOpenPage) {
          setLoadedImageId(null);
        }
      };
      // Pending edits are saved before the page is re-read, or the reload would drop them.
      if (reloadOpenPage && pendingSavesRef.current.size > 0) {
        void flushPendingSaves().then(refresh);
      } else {
        Promise.resolve().then(refresh);
      }

      if (reloadOpenPage) {
        console.log(
          `SSE event: Reloading page layers due to ${data.type} job completion`,
        );
        showToast("New layers available — refreshed", "success");
      }
    });
  }, [subscribe, selectedPage, pages, showToast, flushPendingSaves]);

  // Window title synchronization
  useEffect(() => {
    if (selectedChapter) {
      const seriesTitle = selectedSeries ? selectedSeries.title : "Series";
      const chapterNum = selectedChapter.chapterNumber;
      const pageNum = curPageNum;
      document.title = `[tl-hub] ${seriesTitle} - Ch. ${chapterNum} Page ${pageNum}`;
    } else {
      document.title = "tl-hub - Manga Translation Platform";
    }
    return () => {
      document.title = "tl-hub";
    };
  }, [selectedSeries, selectedChapter, curPageNum]);

  // Chapter navigation logic
  const sortedChapters = [...chapters].sort(
    (a, b) => a.chapterNumber - b.chapterNumber,
  );
  const currentChapterIdx = sortedChapters.findIndex(
    (c) => c.id === selectedChapter?.id,
  );
  const prevChapter =
    currentChapterIdx > 0
      ? sortedChapters.at(currentChapterIdx - 1) || null
      : null;
  const nextChapter =
    currentChapterIdx !== -1 && currentChapterIdx < sortedChapters.length - 1
      ? sortedChapters.at(currentChapterIdx + 1) || null
      : null;

  // isTouchScreen is detected once at mount — no effect needed, computed directly
  // (avoids react-hooks/set-state-in-effect lint error)

  // Confirm modal state
  const [confirmModal, setConfirmModal] = useState<{
    isOpen: boolean;
    title: string;
    message: string;
    confirmText?: string;
    cancelText?: string;
    isDangerous?: boolean;
    onConfirm: () => void;
    onCancel?: () => void;
  }>({
    isOpen: false,
    title: "",
    message: "",
    onConfirm: () => {},
  });

  const closeConfirm = () =>
    setConfirmModal((prev) => ({ ...prev, isOpen: false }));

  // Info modal state (replaces browser alert)
  const [infoModal, setInfoModal] = useState<{
    isOpen: boolean;
    title: string;
    message: string;
    type: "success" | "error" | "info" | "warning";
  }>({
    isOpen: false,
    title: "",
    message: "",
    type: "info",
  });

  const showInfo = (
    title: string,
    message: string,
    type: "success" | "error" | "info" | "warning" = "info",
  ) => setInfoModal({ isOpen: true, title, message, type });
  const closeInfo = () => setInfoModal((prev) => ({ ...prev, isOpen: false }));

  // Image ref for export
  const imgRef = useRef<HTMLImageElement>(null);
  // The page's on-screen width before zoom, so canvas markers can be sized in screen pixels: a
  // badge drawn in image pixels shrinks to a speck on a 2500px scan.
  const [displayWidth, setDisplayWidth] = useState(0);
  useEffect(() => {
    const img = imgRef.current;
    if (!img || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => setDisplayWidth(img.clientWidth));
    observer.observe(img);
    return () => observer.disconnect();
  }, [pageImageSrc]);
  /** Image pixels per screen pixel, so overlay badges keep one on-screen size at any zoom. */
  const screenPx = displayWidth > 0 ? imageDims.w / (displayWidth * zoom) : 1;

  // Popover States
  const [activeRegion, setActiveRegion] = useState<OcrRegion | null>(null);
  // Every region redo the Reader is waiting on, each with its own job. The busy flags are derived
  // so one redo finishing cannot clear another's spinner.
  const [pendingRedos, setPendingRedos] = useState<PendingRedo[]>([]);
  // Read by the page re-read, which must not re-run (and re-fetch) each time a redo starts or ends.
  const pendingRedosRef = useRef<PendingRedo[]>([]);
  useEffect(() => {
    pendingRedosRef.current = pendingRedos;
  }, [pendingRedos]);
  const isRedoingRegionOcr = pendingRedos.some((p) => p.type === "ocr");
  const isRedoingRegionTl = pendingRedos.some((p) => p.type === "translation");

  // The current OCR pass's regions: the newest full OCR layer plus the region-redo overlays above
  // it. Not read from visibility: OCR layers are created hidden (2026-09-28) so their text is not
  // painted over the cleaned page, and the eye only decides that.
  const currentOcrRegionIds = React.useMemo(() => {
    const ocrLayers = layers.filter((lData) => lData.layer.type === "ocr");
    const newestPass = ocrLayers
      .filter(
        (lData) =>
          (lData.layer.metadataJson as { overlay?: boolean } | undefined)
            ?.overlay !== true,
      )
      .reduce<number | null>(
        (newest, lData) =>
          newest === null || lData.layer.zOrder > newest
            ? lData.layer.zOrder
            : newest,
        null,
      );
    const ids = new Set<string>();
    ocrLayers.forEach((lData) => {
      if (newestPass !== null && lData.layer.zOrder < newestPass) return;
      lData.elements.forEach((el) => {
        if (el.regionId) ids.add(el.regionId);
      });
    });
    return ids;
  }, [layers]);

  const filteredOcrRegions = React.useMemo(() => {
    const hasOcrLayer = layers.some((lData) => lData.layer.type === "ocr");
    if (!hasOcrLayer) return ocrRegions;
    return ocrRegions.filter((r) => currentOcrRegionIds.has(r.id));
  }, [ocrRegions, layers, currentOcrRegionIds]);

  const filteredConversations = React.useMemo(() => {
    const hasOcrLayer = layers.some((lData) => lData.layer.type === "ocr");
    if (!hasOcrLayer) return conversations;
    return conversations.filter((conv) =>
      conv.regions.some((cr) => currentOcrRegionIds.has(cr.regionId)),
    );
  }, [conversations, layers, currentOcrRegionIds]);

  const sortedLayers = React.useMemo(() => {
    return [...layers].sort((a, b) => a.layer.zOrder - b.layer.zOrder);
  }, [layers]);

  // Tracker R7: the page's cleanup patches, in the export's paint order, drawn between the page
  // image and every text layer. All regions, not the OCR-layer filter: a patch does not depend on
  // which OCR boxes are showing.
  const patches = React.useMemo(
    () => paintedPatches(layers, ocrRegions),
    [layers, ocrRegions],
  );
  const inpaintingView =
    inpaintingPageId !== null && inpaintingPageId === selectedPage?.id;
  const allRegionsById = React.useMemo(
    () => new Map(ocrRegions.map((region) => [region.id, region])),
    [ocrRegions],
  );
  // The mask editor's patch list: topmost first, as the layer list reads.
  const patchListItems = React.useMemo<PatchListItem[]>(() => {
    const inpaintingLayers = sortedLayers.filter(({ layer }) =>
      isInpaintingLayer(layer),
    );
    const layerNumber = new Map(
      inpaintingLayers.map(({ layer }, i) => [layer.id, i + 1]),
    );
    return [...patches].reverse().map(({ element, width, height }) => {
      const region = element.regionId
        ? allRegionsById.get(element.regionId)
        : undefined;
      const text = region
        ? (region.translatedText || region.text || "").replace(/\s+/g, " ")
        : "";
      return {
        id: element.id,
        label: region ? text || "Region patch" : "Hand-marked patch",
        detail: `Inpainting ${layerNumber.get(element.layerId) ?? "?"} · ${Math.round(width)}×${Math.round(height)}`,
      };
    });
  }, [patches, sortedLayers, allRegionsById]);
  const patchUrls = usePatchImageUrls(
    selectedPage?.id,
    user.token,
    patches.map((patch) => patch.patchSha256),
  );
  // The overlay (patches and text) waits for the page's patches, so the English is never drawn
  // over un-erased Japanese; after a second it shows anyway, with whatever has arrived.
  const [patchWaitOverFor, setPatchWaitOverFor] = useState<string | null>(null);
  useEffect(() => {
    if (!isImageLoaded || !selectedPage) return;
    const pageId = selectedPage.id;
    const timer = window.setTimeout(() => setPatchWaitOverFor(pageId), 1000);
    return () => window.clearTimeout(timer);
  }, [isImageLoaded, selectedPage]);
  const patchesSettled =
    patchWaitOverFor === selectedPage?.id ||
    patches.every((patch) => patchUrls[patch.patchSha256]);
  // Only fetched in the mask editor, which tints each patch's mask where it sits.
  const maskUrls = usePatchImageUrls(
    selectedPage?.id,
    user.token,
    inpaintingView
      ? patches.flatMap((patch) =>
          patch.element.cleanupRef ? [patch.element.cleanupRef.maskSha256] : [],
        )
      : [],
  );
  const handleInpaintingLayerClick = (layerId: string) =>
    setInpaintingPageId(
      inpaintingView && activeLayerId === layerId
        ? null
        : (selectedPage?.id ?? null),
    );
  const selectedPatch =
    selectedItem?.isLayerElement && isPatchElement(selectedItem as LayerElement)
      ? (selectedItem as LayerElement)
      : null;

  // Compute union bounding box for conversations
  const conversationsWithRegions = React.useMemo(() => {
    if (!groupByConversation || filteredConversations.length === 0) {
      return [];
    }

    return filteredConversations
      .map((conv) => {
        const regionsInConv = conv.regions
          .map((cr) => filteredOcrRegions.find((r) => r.id === cr.regionId))
          .filter((r): r is OcrRegion => !!r);

        let bboxX = 0,
          bboxY = 0,
          bboxW = 0,
          bboxH = 0;
        if (regionsInConv.length > 0) {
          const minX = Math.min(...regionsInConv.map((r) => r.bboxX));
          const minY = Math.min(...regionsInConv.map((r) => r.bboxY));
          const maxX = Math.max(...regionsInConv.map((r) => r.bboxX + r.bboxW));
          const maxY = Math.max(...regionsInConv.map((r) => r.bboxY + r.bboxH));
          bboxX = minX;
          bboxY = minY;
          bboxW = maxX - minX;
          bboxH = maxY - minY;
        }

        return {
          ...conv,
          regions: regionsInConv,
          bboxX,
          bboxY,
          bboxW,
          bboxH,
          approved:
            regionsInConv.length > 0 && regionsInConv.every((r) => r.approved),
        };
      })
      .filter((c) => c.regions.length > 0);
  }, [filteredConversations, filteredOcrRegions, groupByConversation]);

  // Unified list of renderable items (conversations or standalone regions)
  // Everything on the page a person still has to look at, in reading order: uncertain cleanup,
  // QA flags, failed or missing translations, and text that does not fit its box. Rejected and
  // SFX regions are settled and never counted. Only while a translation layer is shown: a page
  // mid-pipeline, or one whose translation the user has hidden, would otherwise list every region
  // as "not translated".
  const issueElements = React.useMemo(
    () => translationElementByRegion(layers),
    [layers],
  );
  // G1: refit once the page's web fonts arrive. The canvas below fits while it renders, so the
  // state change re-renders it; this memo caches fits, so it takes the version as a dependency.
  const fontsVersion = useFontsVersion(
    React.useMemo(() => layers.flatMap((l) => l.elements), [layers]),
  );
  const overflowingElementIds = React.useMemo(() => {
    const ids = new Set<string>();
    for (const { layer, elements } of layers) {
      if (layer.type !== "translation" || !isLayerShown(layer, layers))
        continue;
      for (const element of elements) {
        if (
          element.visible === true &&
          (element.text || "").trim() &&
          elementFit(element, textBoxGeometry).overflow
        ) {
          ids.add(element.id);
        }
      }
    }
    return ids;
    // fontsVersion is not read: a change means the same text now measures differently.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layers, textBoxGeometry, fontsVersion]);
  // Issues are judged against what is drawn: with every translation layer hidden there is
  // nothing to judge, and the review tally freezes instead of reading that as all settled.
  const reviewable = layers.some(
    (l) => l.layer.type === "translation" && isLayerShown(l.layer, layers),
  );
  // #182: text that runs into another box's text, judged on the lines as the renderer draws them.
  // The backend shrinks what it safely can after a pipeline render; what is left shows up here and
  // clears as soon as it is fixed. Only the element that draws each region counts, so a redo
  // overlay never collides with the reading it replaces.
  const textCollisions = React.useMemo(() => {
    const context =
      typeof document === "undefined"
        ? null
        : document.createElement("canvas").getContext("2d");
    if (!context) return new Map();
    const measure = (font: string, text: string) => {
      context.font = font;
      return context.measureText(text).width;
    };
    return collisionsByRegion(
      drawnTexts(
        issueElements.values(),
        (element) => elementFit(element, textBoxGeometry),
        measure,
      ),
      new Map(ocrRegions.map((region) => [region.id, region])),
    );
    // fontsVersion is not read: a change means the same text now measures differently.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [issueElements, ocrRegions, textBoxGeometry, fontsVersion]);
  // Text the layout could only fit at an unreadable size, usually a split-off balloon column.
  const tooSmall = React.useMemo(
    () =>
      tooSmallRegions(
        ocrRegions,
        issueElements,
        (element) => elementFit(element, textBoxGeometry).fontSize,
      ),
    // fontsVersion is not read: a change means the same text now measures differently.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [ocrRegions, issueElements, textBoxGeometry, fontsVersion],
  );
  const issues = React.useMemo(
    () =>
      reviewable
        ? regionIssues(
            ocrRegions,
            issueElements,
            overflowingElementIds,
            textCollisions,
            tooSmall,
          )
        : [],
    [
      reviewable,
      ocrRegions,
      issueElements,
      overflowingElementIds,
      textCollisions,
      tooSmall,
    ],
  );
  const regionIds = React.useMemo(
    () => new Set(ocrRegions.map((r) => r.id)),
    [ocrRegions],
  );
  const reviewTally = useReviewTally({
    pageId: selectedPage?.id ?? null,
    issues,
    regionIds,
    reviewable,
  });
  const markActedOn = reviewTally.markActedOn;
  // Settling a region here also tells the notification drawer's "Needs review" list to look again.
  const markRegionSettled = useCallback(
    (regionId: string) => {
      markActedOn(regionId);
      announceReviewChange();
    },
    [markActedOn],
  );

  const selectRegionForReview = useCallback(
    (r: OcrRegion) => {
      setSelectedItem(regionSelection(r));
      setActiveRegion(r);
      setShowRightSidebar(true);
    },
    [setShowRightSidebar],
  );

  const selectedRegionId =
    typeof selectedItem?.id === "string" &&
    selectedItem.id.startsWith("region-")
      ? selectedItem.id.slice("region-".length)
      : null;

  /** Step through the issues from the one open in the inspector (or from the start). */
  const handleStepIssue = useCallback(
    (delta: -1 | 1) => {
      if (issues.length === 0) return;
      const current = issues.findIndex((i) => i.region.id === selectedRegionId);
      const next =
        current < 0
          ? delta > 0
            ? 0
            : issues.length - 1
          : (current + delta + issues.length) % issues.length;
      selectRegionForReview(issues[next].region);
    },
    [issues, selectedRegionId, selectRegionForReview],
  );
  const handleReviewNext = useCallback(
    () => handleStepIssue(1),
    [handleStepIssue],
  );
  const handleSelectIssue = useCallback(
    (issue: RegionIssue) => selectRegionForReview(issue.region),
    [selectRegionForReview],
  );

  // Merge mode: pick the fragments that form one text block, on the page or in the sidebar list.
  const [mergeMode, setMergeMode] = useState(false);
  const [mergeSelection, setMergeSelection] = useState<string[]>([]);
  const [isMerging, setIsMerging] = useState(false);
  const handleToggleMergeMode = useCallback(() => {
    setMergeMode((on) => !on);
    setMergeSelection([]);
    setSelectedItem(null);
    setShowRightSidebar(true);
  }, [setShowRightSidebar]);
  const handleToggleMergeRegion = useCallback((regionId: string) => {
    setMergeSelection((prev) =>
      prev.includes(regionId)
        ? prev.filter((id) => id !== regionId)
        : [...prev, regionId],
    );
  }, []);
  // The order a merge will read the picked pieces in comes from the backend's dry run, the same
  // code that merges, so what is shown is what will happen. Asked again whenever the pick changes.
  const [fetchedPreview, setFetchedPreview] = useState<MergePreview | null>(
    null,
  );
  const mergePageId = selectedPage?.id;
  const wantsPreview = mergeMode && !!mergePageId && mergeSelection.length >= 2;
  useEffect(() => {
    if (!wantsPreview) return;
    let stale = false;
    const timer = window.setTimeout(() => {
      void safeFetch(`/api/pages/${mergePageId}/regions/merge`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${user.token}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ regionIds: mergeSelection, dryRun: true }),
      })
        .then((res) => (res.ok ? res.json() : null))
        .then((body: { order?: string[]; text?: string } | null) => {
          if (stale) return;
          setFetchedPreview(
            body?.order ? { order: body.order, text: body.text ?? "" } : null,
          );
        })
        .catch(() => {
          if (!stale) setFetchedPreview(null);
        });
    }, 200);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [wantsPreview, mergePageId, mergeSelection, user.token]);
  // Only a preview of exactly the current pick counts; an older answer is not this pick's order.
  const mergePreview =
    wantsPreview &&
    fetchedPreview &&
    fetchedPreview.order.length === mergeSelection.length &&
    fetchedPreview.order.every((id) => mergeSelection.includes(id))
      ? fetchedPreview
      : null;
  // Picked piece → its place in the reading order (1-based), for the numbers on the page.
  const mergePosition = React.useMemo(() => {
    const positions = new Map<string, number>();
    mergePreview?.order.forEach((id, i) => positions.set(id, i + 1));
    return positions;
  }, [mergePreview]);

  const renderItems = React.useMemo(() => {
    if (!groupByConversation || filteredConversations.length === 0) {
      return filteredOcrRegions.map((r) => ({
        id: `region-${r.id}`,
        isConversation: false,
        regions: [r],
        bboxX: r.bboxX,
        bboxY: r.bboxY,
        bboxW: r.bboxW,
        bboxH: r.bboxH,
        approved: r.approved === true,
        sceneType: "speech",
        originalRegion: r,
      }));
    }

    const groupedRegionIds = new Set(
      filteredConversations.flatMap((c) => c.regions.map((r) => r.regionId)),
    );

    const convItems = conversationsWithRegions.map((conv) => ({
      id: `conv-${conv.id}`,
      isConversation: true,
      regions: conv.regions,
      bboxX: conv.bboxX,
      bboxY: conv.bboxY,
      bboxW: conv.bboxW,
      bboxH: conv.bboxH,
      approved: conv.approved,
      sceneType: conv.sceneType,
      conversationData: conv,
    }));

    const ungroupedItems = filteredOcrRegions
      .filter((r) => !groupedRegionIds.has(r.id))
      .map((r) => ({
        id: `region-${r.id}`,
        isConversation: false,
        regions: [r],
        bboxX: r.bboxX,
        bboxY: r.bboxY,
        bboxW: r.bboxW,
        bboxH: r.bboxH,
        approved: r.approved === true,
        sceneType: "speech",
        originalRegion: r,
      }));

    return [...convItems, ...ungroupedItems];
  }, [
    groupByConversation,
    filteredOcrRegions,
    filteredConversations,
    conversationsWithRegions,
  ]);

  // Helper to fetch and cache a page
  const fetchPageDetails = useCallback(
    async (pageId: string) => {
      const cacheKey = pageId;
      const hit = readDetailsCache(cacheKey);
      if (hit) {
        return hit;
      }

      const epoch = cacheEpochRef.current;
      const detailsUrl = `/api/pages/${pageId}`;

      const detailsRes = await safeFetch(detailsUrl, {
        headers: { Authorization: `Bearer ${user.token}` },
      });

      if (!detailsRes.ok) throw new Error("Image details fetch failed");

      const detailsData = await detailsRes.json();

      const cachedData = {
        panels: detailsData.panels || [],
        ocrRegions: detailsData.ocrRegions || [],
        conversations: detailsData.conversations || [],
        layers: detailsData.layers || [],
        // Original pixel dimensions. Overlay coordinates are stored in this space, so the reader
        // must not infer it from the displayed image — see setImageDimsFromSource.
        imageWidth: detailsData.image?.width ?? null,
        imageHeight: detailsData.image?.height ?? null,
      };

      // Only cache if no invalidation happened while we were awaiting.
      if (cacheEpochRef.current === epoch) {
        writeDetailsCache(cacheKey, cachedData);
      }
      return cachedData;
    },
    [user.token, readDetailsCache, writeDetailsCache],
  );

  // Fetch page details (panels, OCR regions, conversations) when page selection updates
  useEffect(() => {
    if (selectedPage && loadedImageId !== selectedPage.id) {
      const currentPageId = selectedPage.id;
      const currentImageId = selectedPage.imageId;
      const reloadingShownPage = shownPageIdRef.current === currentPageId;
      const isWaitingOn = (regionId: string) =>
        pendingRedosRef.current.some((p) => p.regionId === regionId);
      const currentPageIndex = pages.findIndex((p) => p.id === currentPageId);

      // --- SYNCHRONOUS CACHE HIT ---
      // Plain reads here. The LRU touch happens below, after the state is applied, so this
      // stays a lookup rather than a mutation feeding straight into setState.
      const cached =
        pageDetailsCache.current.get(currentPageId) ??
        pageDetailsCache.current.get(currentImageId);
      if (cached) {
        setPanels(cached.panels);
        setOcrRegions(cached.ocrRegions);
        setConversations(cached.conversations);
        setLayers(cached.layers);
        setImageDimsFromSource(cached.imageWidth, cached.imageHeight);
        if (cached.layers.length > 0) {
          setActiveLayerId(cached.layers[0].layer.id);
        } else {
          setActiveLayerId(null);
        }
        setSelectedItem((prev) =>
          reloadingShownPage
            ? selectionAfterReload(prev, isWaitingOn, cached.ocrRegions)
            : null,
        );
        shownPageIdRef.current = currentPageId;
        setLoadedImageId(currentPageId);
        setIsLoadingPageDetails(false);
        // Mark most-recently-used now that the page is actually on screen.
        touchDetailsCache(currentPageId);
        touchDetailsCache(currentImageId);
      } else {
        // Re-reading the page already on screen (a job finished for it) keeps what is shown, and
        // a selected region, until the fresh copy lands: dropping the selection hid a redo still
        // waiting on that region whenever another tab's job finished on the same page.
        if (reloadingShownPage) {
          setSelectedItem((prev) => selectionAfterReload(prev, isWaitingOn));
        } else {
          // Clear stale data immediately so old chapter's overlays don't flash
          // on the new image while the fetch is in-flight.
          setPanels([]);
          setOcrRegions([]);
          setConversations([]);
          setLayers([]);
          setSelectedItem(null);
        }
        setIsLoadingPageDetails(true);

        // Snapshot what this request is for. A response is only applied if the
        // reader still wants this page (no navigation) and the cache has not
        // been invalidated meanwhile (no job completed for it).
        const requestEpoch = cacheEpochRef.current;
        requestedPageIdRef.current = currentPageId;
        const isCurrentRequest = () =>
          requestedPageIdRef.current === currentPageId &&
          cacheEpochRef.current === requestEpoch;

        fetchPageDetails(currentPageId)
          .then((data) => {
            if (isCurrentRequest()) {
              setPanels(data.panels);
              setOcrRegions(data.ocrRegions);
              setConversations(data.conversations);
              setLayers(data.layers);
              setImageDimsFromSource(data.imageWidth, data.imageHeight);
              if (data.layers.length > 0) {
                setActiveLayerId(data.layers[0].layer.id);
              } else {
                setActiveLayerId(null);
              }
              if (reloadingShownPage) {
                setSelectedItem((prev) =>
                  selectionAfterReload(prev, isWaitingOn, data.ocrRegions),
                );
                setActiveRegion((prev) =>
                  prev
                    ? (data.ocrRegions.find(
                        (r: OcrRegion) => r.id === prev.id,
                      ) ?? null)
                    : prev,
                );
              } else {
                setSelectedItem(null);
              }
              shownPageIdRef.current = currentPageId;
              setLoadedImageId(currentPageId);
              setIsLoadingPageDetails(false);
            }
          })
          .catch((err) => {
            console.error("Error loading page details:", err);
            if (isCurrentRequest()) {
              setIsLoadingPageDetails(false);
            }
          });
      }

      // --- DETAILS PREFETCH WINDOW ---
      // Image prefetching deliberately does NOT happen here — see the effect below, which waits
      // for the current page to finish loading first. Details are small JSON and can go now.
      if (currentPageIndex !== -1) {
        const windowStart = Math.max(0, currentPageIndex - 2);
        const windowEnd = Math.min(pages.length, currentPageIndex + 3);
        const nearbyPages = pages.slice(windowStart, windowEnd);
        const pagesToPrefetch = nearbyPages.filter(
          (p) => p.id !== currentPageId,
        );

        // A nearby page's cleanup patches are warmed with its details: they are what makes the
        // page look translated, and fetching them only once the page is on screen showed the
        // English over un-erased Japanese for up to a second (measured 2026-09-28).
        const warmPatches = (pageId: string, data: PageDetails) => {
          for (const patch of paintedPatches(data.layers, data.ocrRegions)) {
            void loadSceneAssetUrl(
              pageId,
              patch.patchSha256,
              user.token,
              "low",
            );
          }
        };
        pagesToPrefetch.forEach((p) => {
          const cached = pageDetailsCache.current.get(p.id);
          if (cached) {
            warmPatches(p.id, cached);
          } else if (!prefetchQueue.current.has(p.id)) {
            prefetchQueue.current.add(p.id);

            // Prefetch details (must use the PAGE id, not the image id).
            // The queue tracks in-flight requests only -- it is cleared either way once the
            // request settles, and the cache lookup above is what suppresses a redundant
            // refetch. Leaving successful ids queued would permanently block re-prefetching a
            // page after the LRU evicts it.
            fetchPageDetails(p.id)
              .then((data) => warmPatches(p.id, data))
              .catch((e) => {
                console.error("Prefetch error", e);
              })
              .finally(() => {
                prefetchQueue.current.delete(p.id);
              });
          }
        });

        // No window eviction here any more: writeDetailsCache bounds the cache by LRU.
        // Evicting by window was what made a four-page round trip re-fetch everything it
        // had just loaded.
      }
    }
    // cacheEpoch is a dependency so an invalidation re-runs this effect even
    // when loadedImageId is already null and nothing else changed.
  }, [
    selectedPage,
    loadedImageId,
    pages,
    fetchPageDetails,
    setImageDimsFromSource,
    touchDetailsCache,
    user.token,
    cacheEpoch,
  ]);

  // Reset pan/zoom on page changes
  useEffect(() => {
    Promise.resolve().then(() => {
      setZoom(1.0);
      setPan({ x: 0, y: 0 });
      setSelectedItem(null);
      setActiveRegion(null);
      setUndoStack([]);
      setRedoStack([]);
      setInteractionMode("none");
    });
  }, [pageNumber, setZoom]);

  // Reset interaction mode on selectedItem ID changes
  const prevSelectedItemIdRef = useRef<string | number | null>(null);
  useEffect(() => {
    const currentId = selectedItem?.id || null;
    if (currentId !== prevSelectedItemIdRef.current) {
      prevSelectedItemIdRef.current = currentId;
      setInteractionMode("none");
    }
  }, [selectedItem]);

  // History Undo/Redo operations
  const pushToHistoryStack = useCallback(
    (prevState: LayerElement, companions: LayerElement[] = []) => {
      const entry: UndoEntry = { ...prevState };
      if (companions.length) entry.with = companions.map((el) => ({ ...el }));
      setUndoStack((prev) => [...prev.slice(-49), entry]);
      setRedoStack([]);
    },
    [],
  );

  // Declared before handleUndo/handleRedo so the callbacks can reference it
  const handleSaveElementChanges = useCallback(
    async (
      element: LayerElement,
      showAlert: boolean = true,
      // false when the caller saves several elements and renders once after the last.
      render: boolean = true,
    ) => {
      const id = element.id;
      pendingSavesRef.current.delete(id);
      const saved = await saveElementChanges(
        element,
        showAlert,
        user.token,
        showToast,
        showError,
      );
      setDirtyElements((prev) => {
        if (!prev.has(id)) return prev;
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
      if (saved) recheckKeptRegions([element], selectedPage?.id ?? null);
      if (render && selectedPage) {
        requestRenderNow(selectedPage.id).catch((err) =>
          console.error("Render request failed", err),
        );
      }
      return saved;
    },
    [
      user.token,
      showToast,
      showError,
      selectedPage,
      requestRenderNow,
      recheckKeptRegions,
    ],
  );

  /**
   * Renders the open page after a hand edit that is not an element save: deleting or restoring a
   * patch, adding or deleting an element, showing, hiding or deleting a layer. Element saves
   * render when they flush; these used to wait for Export (user review, 2026-10-02).
   */
  const renderCurrentPage = useCallback(() => {
    if (!selectedPage) return;
    requestRenderNow(selectedPage.id).catch((err) =>
      console.error("Render request failed", err),
    );
  }, [selectedPage, requestRenderNow]);

  const triggerAutoSave = useCallback(
    (element: LayerElement) => {
      const id = element.id;
      setDirtyElements((prev) => {
        if (prev.has(id)) return prev;
        const next = new Set(prev);
        next.add(id);
        return next;
      });
      pendingSavesRef.current.set(id, {
        element,
        pageId: selectedPage?.id ?? null,
      });
      if (autoSaveTimerRef.current) clearTimeout(autoSaveTimerRef.current);
      autoSaveTimerRef.current = setTimeout(() => {
        void flushPendingSaves();
      }, AUTOSAVE_IDLE_MS);
    },
    [selectedPage, flushPendingSaves],
  );

  const saveAllPendingChanges = flushPendingSaves;

  /** Tracker R7: deletes a patch element, as one undoable step. */
  const deletePatchElement = useCallback(
    async (element: LayerElement): Promise<boolean> => {
      const res = await safeFetch(`/api/layer-elements/${element.id}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${user.token}` },
      });
      if (!res.ok) {
        showToast("Could not delete the patch.", "error");
        return false;
      }
      // Its snapshot on the undo stack keeps the edit; restoring it makes a new element.
      dropPendingEdit(element.id);
      setLayers((prevLayers) =>
        prevLayers.map((l) => ({
          ...l,
          elements: l.elements.filter((el) => el.id !== element.id),
        })),
      );
      setSelectedItem((prev) => (prev?.id === element.id ? null : prev));
      renderCurrentPage();
      return true;
    },
    [user.token, showToast, renderCurrentPage, dropPendingEdit],
  );

  /** Re-creates a deleted patch from its snapshot; every stacked step for it follows the new id. */
  const restorePatchElement = useCallback(
    async (snapshot: LayerElement): Promise<LayerElement | null> => {
      const res = await safeFetch(`/api/layers/${snapshot.layerId}/elements`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: JSON.stringify({
          x: snapshot.x,
          y: snapshot.y,
          maxWidth: snapshot.maxWidth,
          maxHeight: snapshot.maxHeight,
          rotation: 0,
          visible: snapshot.visible === true,
          opacity: snapshot.opacity ?? undefined,
          regionId: snapshot.regionId ?? undefined,
          cleanupRef: snapshot.cleanupRef,
          hiddenWithText: snapshot.hiddenWithText === true,
        }),
      });
      if (!res.ok) {
        showToast("Could not restore the patch.", "error");
        return null;
      }
      const restored = (await res.json()) as LayerElement;
      const follow = <T extends LayerElement>(element: T): T =>
        element.id === snapshot.id ? { ...element, id: restored.id } : element;
      const remap = (entries: UndoEntry[]) =>
        entries.map((entry) => {
          const moved = follow(entry);
          return entry.with
            ? { ...moved, with: entry.with.map(follow) }
            : moved;
        });
      setUndoStack(remap);
      setRedoStack(remap);
      setLayers((prevLayers) =>
        prevLayers.map((l) =>
          l.layer.id === restored.layerId
            ? { ...l, elements: [...l.elements, restored] }
            : l,
        ),
      );
      renderCurrentPage();
      return restored;
    },
    [user.token, showToast, renderCurrentPage],
  );

  /**
   * Puts one undo/redo step's element states (the element and any `with` companions) into the
   * page, and returns the step that reverses it: those elements as they are now.
   */
  const applyHistoryStep = useCallback(
    (step: UndoEntry): UndoEntry | null => {
      const [element, companions] = splitStep(step);
      const states = [element, ...companions];
      const byId = new Map(states.map((state) => [state.id, state]));
      const current = new Map<string, LayerElement>();
      for (const l of layers) {
        for (const el of l.elements) {
          if (byId.has(el.id)) current.set(el.id, { ...el });
        }
      }
      setLayers((prevLayers) =>
        prevLayers.map((l) =>
          l.elements.some((el) => byId.has(el.id))
            ? {
                ...l,
                elements: l.elements.map((el) => byId.get(el.id) ?? el),
              }
            : l,
        ),
      );
      setSelectedItem((prev) => {
        const restored = prev ? byId.get(prev.id) : undefined;
        return restored
          ? ({ ...restored, isLayerElement: true } as SelectedItemType)
          : prev;
      });
      const inverse = current.get(element.id);
      if (!inverse) return null;
      const inverseCompanions = companions
        .map((companion) => current.get(companion.id))
        .filter((el): el is LayerElement => Boolean(el));
      return inverseCompanions.length
        ? { ...inverse, with: inverseCompanions }
        : inverse;
    },
    [layers],
  );

  /** Saves a step's elements, then renders the page once. */
  const saveHistoryStep = useCallback(
    async (step: UndoEntry) => {
      const [element, companions] = splitStep(step);
      if (!companions.length) {
        await handleSaveElementChanges(element, false);
        return;
      }
      // Rendered only once every element saved: a failed save has its own Retry, and a render
      // of half a step would show the text and its patch out of step.
      const saved = await Promise.all(
        [element, ...companions].map((el) =>
          handleSaveElementChanges(el, false, false),
        ),
      );
      if (saved.every(Boolean)) renderCurrentPage();
    },
    [handleSaveElementChanges, renderCurrentPage],
  );

  const handleUndo = useCallback(async () => {
    if (undoStack.length === 0) return;
    const previous = undoStack.at(-1);
    if (!previous) return;
    setUndoStack((prev) => prev.slice(0, -1));
    if (previous.op === "delete") {
      // A failed restore (an error reply, or the request throwing) puts the step back, so the
      // patch the toast promised Undo would bring back still can be.
      const restored = await restorePatchElement(previous).catch(() => {
        showToast("Could not restore the patch.", "error");
        return null;
      });
      if (restored) {
        setRedoStack((prev) => [...prev, { ...restored, op: "delete" }]);
      } else {
        setUndoStack((prev) => [...prev, previous]);
      }
      return;
    }

    const inverse = applyHistoryStep(previous);
    if (inverse) setRedoStack((prev) => [...prev, inverse]);
    await saveHistoryStep(previous);
  }, [
    undoStack,
    applyHistoryStep,
    saveHistoryStep,
    restorePatchElement,
    showToast,
  ]);

  const handleRedo = useCallback(async () => {
    if (redoStack.length === 0) return;
    const next = redoStack.at(-1);
    if (!next) return;
    setRedoStack((prev) => prev.slice(0, -1));
    if (next.op === "delete") {
      if (await deletePatchElement(next)) {
        setUndoStack((prev) => [...prev, { ...next, op: "delete" }]);
      }
      return;
    }

    const inverse = applyHistoryStep(next);
    if (inverse) setUndoStack((prev) => [...prev, inverse]);
    await saveHistoryStep(next);
  }, [redoStack, applyHistoryStep, saveHistoryStep, deletePatchElement]);

  const handleMoveLayer = useCallback(
    async (layerId: string, direction: "up" | "down") => {
      if (!layerId) return;

      // Use a function state update to get the latest layers safely
      setLayers((prev) => {
        if (prev.length <= 1) return prev;

        const sorted = [...prev].sort(
          (a, b) => a.layer.zOrder - b.layer.zOrder,
        );
        const currentIndex = sorted.findIndex((l) => l.layer.id === layerId);
        if (currentIndex === -1) return prev;

        if (direction === "up" && currentIndex === sorted.length - 1)
          return prev;
        if (direction === "down" && currentIndex === 0) return prev;

        const targetIndex =
          direction === "up" ? currentIndex + 1 : currentIndex - 1;

        const newSorted = [...sorted];
        [newSorted[currentIndex], newSorted[targetIndex]] = [
          newSorted[targetIndex],
          newSorted[currentIndex],
        ];

        const updatedLayersData = newSorted.map((lData, index) => ({
          ...lData,
          layer: { ...lData.layer, zOrder: index },
        }));

        const updates = updatedLayersData.filter((l) => {
          const old = prev.find((oldL) => oldL.layer.id === l.layer.id);
          return !old || old.layer.zOrder !== l.layer.zOrder;
        });

        // Fire async requests. One batch id makes them one layer undo step (F4).
        const batch = newLayerOpBatch();
        const requests = updates.map((lData) =>
          safeFetch(`/api/layers/${lData.layer.id}`, {
            method: "PUT",
            headers: {
              "Content-Type": "application/json",
              Authorization: `Bearer ${user.token}`,
              "X-Layer-Op-Batch": batch,
            },
            body: JSON.stringify({ zOrder: lData.layer.zOrder }),
          }).catch((err) =>
            console.error("Failed to update layer zOrder:", err),
          ),
        );
        void Promise.allSettled(requests).then(() =>
          refreshLayerHistoryRef.current(),
        );

        return updatedLayersData;
      });
    },
    [user.token],
  );

  // Key Down Listener for undo/redo and layer reordering
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      // Save now, from anywhere, the inspector's fields included.
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void flushPendingSaves();
        return;
      }
      const target = e.target as HTMLElement;
      if (
        target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable
      ) {
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z") {
        e.preventDefault();
        handleUndo();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "y") {
        e.preventDefault();
        handleRedo();
      } else if (e.shiftKey && e.key === "ArrowUp") {
        e.preventDefault();
        if (activeLayerId) handleMoveLayer(activeLayerId, "up");
      } else if (e.shiftKey && e.key === "ArrowDown") {
        e.preventDefault();
        if (activeLayerId) handleMoveLayer(activeLayerId, "down");
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    handleUndo,
    handleRedo,
    activeLayerId,
    handleMoveLayer,
    flushPendingSaves,
  ]);

  /**
   * Show or hide one element by identity, without it having to be the selected one.
   *
   * AUDIT-F15: `handleUpdateSelectedElement` can only act on whatever is selected, and selecting
   * an element means clicking it on the canvas — which a hidden element cannot be. That made
   * hiding a one-way door. The layer panel's element list drives this instead.
   */
  const handleSetElementVisibility = useCallback(
    (element: LayerElement, visible: boolean) => {
      // A patch shown or hidden by itself is no longer one its text hid (#237).
      const updated = {
        ...element,
        visible,
        ...(isPatchElement(element) ? { hiddenWithText: false } : {}),
      } as LayerElement;
      // #237: a region's text takes its cleanup patches with it, in the same undo step.
      const patches = patchesFollowingText(element, visible, layers);
      const previousPatches = patches.map(
        (patch) =>
          layers
            .flatMap((l) => l.elements)
            .find((el) => el.id === patch.id) as LayerElement,
      );
      pushToHistoryStack(element, previousPatches);
      const changed = new Map([updated, ...patches].map((el) => [el.id, el]));
      setLayers((prevLayers) =>
        prevLayers.map((l) => ({
          ...l,
          elements: l.elements.map((el) => changed.get(el.id) ?? el),
        })),
      );
      setSelectedItem((prev: SelectedItemType) => {
        const next = prev ? changed.get(prev.id) : undefined;
        return next ? ({ ...prev, ...next } as SelectedItemType) : prev;
      });
      if (!patches.length) {
        void handleSaveElementChanges(updated, false);
        return;
      }
      void Promise.all(
        [updated, ...patches].map((el) =>
          handleSaveElementChanges(el, false, false),
        ),
      ).then((saved) => {
        if (saved.every(Boolean)) renderCurrentPage();
      });
    },
    [layers, pushToHistoryStack, handleSaveElementChanges, renderCurrentPage],
  );

  const handleUpdateSelectedElement = (updates: Partial<LayerElement>) => {
    setSelectedItem((prev: SelectedItemType) => {
      if (!prev) return null;

      // Push previous state to undo stack
      pushToHistoryStack(prev as LayerElement);

      const updated = { ...prev, ...updates } as LayerElement;

      setLayers((prevLayers) =>
        prevLayers.map((l) => {
          if (l.layer.id === updated.layerId) {
            return {
              ...l,
              elements: l.elements.map((el) =>
                el.id === updated.id ? updated : el,
              ),
            };
          }
          return l;
        }),
      );

      triggerAutoSave(updated);

      return updated as SelectedItemType;
    });
  };

  const handleElementDragStart = (
    e: React.PointerEvent,
    element: LayerElement,
    type: "move" | "resize" = "move",
  ) => {
    e.stopPropagation();
    e.preventDefault();
    (e.target as Element).setPointerCapture(e.pointerId);
    const svg = (e.target as Element).closest("svg") as SVGSVGElement | null;
    if (!svg) return;
    const point = svg.createSVGPoint();
    point.x = e.clientX;
    point.y = e.clientY;
    const svgPoint = point.matrixTransform(svg.getScreenCTM()!.inverse());

    let startPolygon: Polygon | null = null;
    if (element.maskPolygon) {
      try {
        startPolygon = JSON.parse(element.maskPolygon) as Polygon;
      } catch {
        /* ignore */
      }
    }

    setDraggedElement({
      id: element.id,
      type,
      startX: svgPoint.x,
      startY: svgPoint.y,
      startElX: element.x,
      startElY: element.y,
      startElW: element.maxWidth || 100,
      startElH: element.maxHeight || 100,
      startPolygon,
    });
  };

  useEffect(() => {
    if (!draggedElement) return;

    const handlePointerMove = (e: PointerEvent) => {
      const svg = document.querySelector(
        ".svg-overlay",
      ) as SVGSVGElement | null;
      if (!svg) return;

      const point = svg.createSVGPoint();
      point.x = e.clientX;
      point.y = e.clientY;
      const svgPoint = point.matrixTransform(svg.getScreenCTM()!.inverse());

      const dx = svgPoint.x - draggedElement.startX;
      const dy = svgPoint.y - draggedElement.startY;

      // Tracker R7: a patch resizes from its bottom-right corner, stretched to fill (as the
      // export draws it), kept on the page and at least a few pixels big.
      if (draggedElement.type === "resize") {
        const maxWidth = Math.max(
          4,
          Math.min(
            imageDims.w - draggedElement.startElX,
            Math.round(draggedElement.startElW + dx),
          ),
        );
        const maxHeight = Math.max(
          4,
          Math.min(
            imageDims.h - draggedElement.startElY,
            Math.round(draggedElement.startElH + dy),
          ),
        );
        const resize = <T extends { id: string }>(el: T): T =>
          el.id === draggedElement.id ? { ...el, maxWidth, maxHeight } : el;
        setSelectedItem((prev) => (prev ? resize(prev) : prev));
        setLayers((prevLayers) =>
          prevLayers.map((l) =>
            l.elements.some((el) => el.id === draggedElement.id)
              ? { ...l, elements: l.elements.map(resize) }
              : l,
          ),
        );
        return;
      }

      // Clamp position within image bounds
      const newX = Math.max(
        0,
        Math.min(
          imageDims.w - draggedElement.startElW,
          Math.round(draggedElement.startElX + dx),
        ),
      );
      const newY = Math.max(
        0,
        Math.min(
          imageDims.h - draggedElement.startElH,
          Math.round(draggedElement.startElY + dy),
        ),
      );

      // Derive actual clamped deltas for polygon translation
      const clampedDx = newX - draggedElement.startElX;
      const clampedDy = newY - draggedElement.startElY;

      let newMaskPolygon: string | null | undefined = undefined; // undefined = no change
      if (draggedElement.startPolygon) {
        const translated = translatePolygon(
          draggedElement.startPolygon,
          clampedDx,
          clampedDy,
        );
        newMaskPolygon = JSON.stringify(translated);
      }

      setSelectedItem((prev) => {
        if (prev && "id" in prev && prev.id === draggedElement.id) {
          return {
            ...prev,
            x: newX,
            y: newY,
            ...(newMaskPolygon !== undefined
              ? { maskPolygon: newMaskPolygon }
              : {}),
          };
        }
        return prev;
      });

      setLayers((prevLayers) =>
        prevLayers.map((l) => {
          const hasElement = l.elements.some(
            (el) => el.id === draggedElement.id,
          );
          if (hasElement) {
            return {
              ...l,
              elements: l.elements.map((el) =>
                el.id === draggedElement.id
                  ? {
                      ...el,
                      x: newX,
                      y: newY,
                      ...(newMaskPolygon !== undefined
                        ? { maskPolygon: newMaskPolygon }
                        : {}),
                    }
                  : el,
              ),
            };
          }
          return l;
        }),
      );
    };

    const handlePointerUp = async () => {
      if (!draggedElement) return;

      setLayers((prevLayers) => {
        let updatedElement: LayerElement | undefined;
        for (const layer of prevLayers) {
          const found = layer.elements.find(
            (el) => el.id === draggedElement.id,
          );
          if (found) {
            updatedElement = found;
            break;
          }
        }

        if (updatedElement) {
          const originalElement: LayerElement = {
            ...(updatedElement as LayerElement),
            x: draggedElement.startElX,
            y: draggedElement.startElY,
            maxWidth: draggedElement.startElW,
            maxHeight: draggedElement.startElH,
            maskPolygon: draggedElement.startPolygon
              ? JSON.stringify(draggedElement.startPolygon)
              : (updatedElement as LayerElement).maskPolygon,
          };
          setTimeout(() => {
            pushToHistoryStack(originalElement);
            handleSaveElementChanges(updatedElement!, false);
          }, 0);
        }
        return prevLayers;
      });

      setDraggedElement(null);
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
    };
  }, [draggedElement, imageDims, pushToHistoryStack, handleSaveElementChanges]);

  // ---------------------------------------------------------------------------
  // RESHAPE MODE: Enter reshape (auto-generating polygon for rect/ellipse)
  // ---------------------------------------------------------------------------

  const handleEnterReshapeMode = useCallback(
    (element: LayerElement) => {
      if (!element.maskPolygon) {
        // Auto-generate a polygon from the element's bounding box / shape
        const x = element.x,
          y = element.y;
        const w = element.maxWidth || 100,
          h = element.maxHeight || 100;
        const rotation = element.rotation || 0;
        let polygon: Polygon;
        if (element.boxShape === "elliptical") {
          polygon = ellipseToPolygon(
            x + w / 2,
            y + h / 2,
            w / 2,
            h / 2,
            rotation,
            12,
          );
        } else {
          polygon = rectToPolygon(x, y, w, h, rotation);
        }
        // The generated polygon is page-space, so `rectToPolygon`/`ellipseToPolygon` above already
        // placed it at the element's angle.
        const newMaskPolygon = JSON.stringify(
          polygon.map(([px, py]) => [Math.round(px), Math.round(py)]),
        );

        // Capture state for undo before we mutate
        pushToHistoryStack(element as LayerElement);

        // AUDIT-R5: `rotation` is NOT reset to 0 here any more. It used to be, on the reasoning
        // that the angle had been "baked into the polygon" — but only the *outline* was baked.
        // The text has no polygon, so zeroing the field silently straightened every rotated
        // element's glyphs the moment it was reshaped, in the reader as well as the export.
        const updates: Partial<LayerElement> = {
          maskPolygon: newMaskPolygon,
        };
        setSelectedItem((prev) => (prev ? { ...prev, ...updates } : prev));
        setLayers((prev) =>
          prev.map((l) => ({
            ...l,
            elements: l.elements.map((el) =>
              el.id === element.id ? { ...el, ...updates } : el,
            ),
          })),
        );
        // Persist immediately
        handleSaveElementChanges(
          { ...element, ...updates } as LayerElement,
          false,
        );
      }
      setInteractionMode("reshape");
    },
    [pushToHistoryStack, handleSaveElementChanges],
  );

  /** Puts a bent outline back on the element's box, so its corners resize the box again. */
  const handleResetOutlineToBox = useCallback(
    (element: LayerElement) => {
      const polygon = rectToPolygon(
        element.x,
        element.y,
        element.maxWidth || 100,
        element.maxHeight || 100,
        element.rotation || 0,
      );
      const updates: Partial<LayerElement> = {
        maskPolygon: JSON.stringify(
          polygon.map(([px, py]) => [Math.round(px), Math.round(py)]),
        ),
      };
      pushToHistoryStack(element);
      setSelectedItem((prev) =>
        prev && prev.id === element.id ? { ...prev, ...updates } : prev,
      );
      setLayers((prev) =>
        prev.map((l) => ({
          ...l,
          elements: l.elements.map((el) =>
            el.id === element.id ? { ...el, ...updates } : el,
          ),
        })),
      );
      handleSaveElementChanges({ ...element, ...updates }, false);
    },
    [pushToHistoryStack, handleSaveElementChanges],
  );

  // ---------------------------------------------------------------------------
  // RESHAPE MODE: Vertex drag
  // ---------------------------------------------------------------------------

  const handleVertexDragStart = (
    e: React.PointerEvent,
    element: LayerElement,
    vertexIndex: number,
    polygon: Polygon,
  ) => {
    e.stopPropagation();
    e.preventDefault();
    (e.target as Element).setPointerCapture(e.pointerId);
    const svg = (e.target as Element).closest("svg") as SVGSVGElement | null;
    if (!svg) return;
    const point = svg.createSVGPoint();
    point.x = e.clientX;
    point.y = e.clientY;
    const svgPt = point.matrixTransform(svg.getScreenCTM()!.inverse());

    setDraggedVertex({
      elementId: element.id,
      vertexIndex,
      startMouseX: svgPt.x,
      startMouseY: svgPt.y,
      originalPolygon: polygon.map((p) => [...p]) as Polygon,
      originalX: element.x,
      originalY: element.y,
      originalW: element.maxWidth ?? null,
      originalH: element.maxHeight ?? null,
      rotation: element.rotation || 0,
      // Alt-drag is a one-off free move; a bent outline is the user's and always moves freely.
      rectMode:
        !freeShapeCorners &&
        !e.altKey &&
        isRectOutline(element.boxShape, polygon, {
          x: element.x,
          y: element.y,
          w: element.maxWidth || 100,
          h: element.maxHeight || 100,
          rotation: element.rotation || 0,
        }),
    });
  };

  useEffect(() => {
    if (!draggedVertex) return;

    const handlePointerMove = (e: PointerEvent) => {
      const svg = document.querySelector(
        ".svg-overlay",
      ) as SVGSVGElement | null;
      if (!svg) return;
      const point = svg.createSVGPoint();
      point.x = e.clientX;
      point.y = e.clientY;
      const svgPt = point.matrixTransform(svg.getScreenCTM()!.inverse());

      // Clamp new vertex position within image bounds
      const newPos: Point = [
        Math.round(Math.max(0, Math.min(imageDims.w, svgPt.x))),
        Math.round(Math.max(0, Math.min(imageDims.h, svgPt.y))),
      ];

      let newPoly: Polygon;
      let bbox: { x: number; y: number; w: number; h: number };
      if (draggedVertex.rectMode) {
        // A rectangular box stays a rectangle: the corner resizes it along its own angle, the
        // opposite corner held. The other corners may sit off the page, as a turned box's do.
        const resized = resizeRectFromCorner(
          draggedVertex.originalPolygon,
          draggedVertex.vertexIndex,
          newPos,
          draggedVertex.rotation,
          MIN_RECT_SIDE,
        );
        newPoly = resized.polygon;
        bbox = resized;
      } else {
        if (
          !isVertexMoveValid(
            draggedVertex.originalPolygon,
            draggedVertex.vertexIndex,
            newPos,
            imageDims,
            MIN_POLYGON_AREA,
          )
        )
          return; // Reject invalid moves silently

        newPoly = draggedVertex.originalPolygon.map((v, i) =>
          i === draggedVertex.vertexIndex ? newPos : ([...v] as Point),
        ) as Polygon;
        // #179 (AUDIT-R14): the box is the outline measured along the element's own axes. Its
        // page-space bounding box would be a bigger rectangle, which the element then turns again.
        bbox = unrotatedBox(newPoly, draggedVertex.rotation);
      }
      const newMaskPolygon = JSON.stringify(newPoly);

      setSelectedItem((prev) =>
        prev && prev.id === draggedVertex.elementId
          ? {
              ...prev,
              maskPolygon: newMaskPolygon,
              x: bbox.x,
              y: bbox.y,
              maxWidth: bbox.w,
              maxHeight: bbox.h,
            }
          : prev,
      );
      setLayers((prev) =>
        prev.map((l) => ({
          ...l,
          elements: l.elements.map((el) =>
            el.id === draggedVertex.elementId
              ? {
                  ...el,
                  maskPolygon: newMaskPolygon,
                  x: bbox.x,
                  y: bbox.y,
                  maxWidth: bbox.w,
                  maxHeight: bbox.h,
                }
              : el,
          ),
        })),
      );
    };

    const handlePointerUp = async () => {
      // Find updated element
      setLayers((prev) => {
        let updatedElement: LayerElement | undefined;
        for (const l of prev) {
          const found = l.elements.find(
            (el) => el.id === draggedVertex.elementId,
          );
          if (found) {
            updatedElement = found;
            break;
          }
        }

        if (updatedElement) {
          // Undo puts back the box the element had, not one measured from its outline.
          const originalElement: LayerElement = {
            ...(updatedElement as LayerElement),
            maskPolygon: JSON.stringify(draggedVertex.originalPolygon),
            x: draggedVertex.originalX,
            y: draggedVertex.originalY,
            maxWidth: draggedVertex.originalW,
            maxHeight: draggedVertex.originalH,
          };
          setTimeout(() => {
            pushToHistoryStack(originalElement);
            handleSaveElementChanges(updatedElement!, false);
          }, 0);
        }
        return prev;
      });
      setDraggedVertex(null);
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
    };
  }, [
    draggedVertex,
    imageDims,
    MIN_POLYGON_AREA,
    MIN_RECT_SIDE,
    pushToHistoryStack,
    handleSaveElementChanges,
  ]);

  // ---------------------------------------------------------------------------
  // RESHAPE MODE: Rotation handle drag
  // ---------------------------------------------------------------------------

  const handleRotationDragStart = (
    e: React.PointerEvent,
    element: LayerElement,
    polygon: Polygon,
  ) => {
    e.stopPropagation();
    e.preventDefault();
    (e.target as Element).setPointerCapture(e.pointerId);
    const svg = (e.target as Element).closest("svg") as SVGSVGElement | null;
    if (!svg) return;
    const point = svg.createSVGPoint();
    point.x = e.clientX;
    point.y = e.clientY;
    const svgPt = point.matrixTransform(svg.getScreenCTM()!.inverse());

    const centroid = polygonCentroid(polygon);
    const startAngleDeg =
      Math.atan2(svgPt.y - centroid[1], svgPt.x - centroid[0]) *
      (180 / Math.PI);

    setRotationDrag({
      elementId: element.id,
      startAngleDeg,
      originalPolygon: polygon.map((p) => [...p]) as Polygon,
      centroid,
      originalX: element.x,
      originalY: element.y,
      originalW: element.maxWidth || 100,
      originalH: element.maxHeight || 100,
      originalRotation: element.rotation || 0,
    });
  };

  useEffect(() => {
    if (!rotationDrag) return;

    const handlePointerMove = (e: PointerEvent) => {
      const svg = document.querySelector(
        ".svg-overlay",
      ) as SVGSVGElement | null;
      if (!svg) return;
      const point = svg.createSVGPoint();
      point.x = e.clientX;
      point.y = e.clientY;
      const svgPt = point.matrixTransform(svg.getScreenCTM()!.inverse());

      const currentAngleDeg =
        Math.atan2(
          svgPt.y - rotationDrag.centroid[1],
          svgPt.x - rotationDrag.centroid[0],
        ) *
        (180 / Math.PI);
      const deltaAngle = currentAngleDeg - rotationDrag.startAngleDeg;

      const rotatedPoly = rotatePolygon(
        rotationDrag.originalPolygon,
        rotationDrag.centroid,
        deltaAngle,
      );

      if (!isRotationValid(rotatedPoly, imageDims)) return; // All verts must stay in image

      // AUDIT-R5. Rotating changes the element's *angle*. It does not change its box.
      //
      // This used to overwrite x/y/maxWidth/maxHeight with the bounding box of the rotated
      // polygon, which is a different rectangle and a bigger one: a 45°-rotated 100×20 box has an
      // 85×85 bbox. So the box grew every time you turned the element, the fitter sized text for a
      // rectangle that no longer matched the plate, and — because a rotated bbox is fractional —
      // every field in the inspector filled up with numbers like 828.5163351 and the save 400'd
      // (AUDIT-F14).
      //
      // The box is now left exactly as it was and `rotation` carries the angle, which is what both
      // renderers set glyphs along. The mask polygon is page-space, so it *is* rotated here, and
      // rounded so the stored outline stays on whole pixels.
      const roundedPoly: Polygon = rotatedPoly.map(([px, py]) => [
        Math.round(px),
        Math.round(py),
      ]);
      const newMaskPolygon = JSON.stringify(roundedPoly);
      const newRotation = normalizeDegrees(
        rotationDrag.originalRotation + deltaAngle,
      );

      setSelectedItem((prev) =>
        prev && prev.id === rotationDrag.elementId
          ? { ...prev, maskPolygon: newMaskPolygon, rotation: newRotation }
          : prev,
      );
      setLayers((prev) =>
        prev.map((l) => ({
          ...l,
          elements: l.elements.map((el) =>
            el.id === rotationDrag.elementId
              ? { ...el, maskPolygon: newMaskPolygon, rotation: newRotation }
              : el,
          ),
        })),
      );
    };

    const handlePointerUp = async () => {
      setLayers((prev) => {
        let updatedElement: LayerElement | undefined;
        for (const l of prev) {
          const found = l.elements.find(
            (el) => el.id === rotationDrag.elementId,
          );
          if (found) {
            updatedElement = found;
            break;
          }
        }

        if (updatedElement) {
          // The box was never touched, so undo only has to put the angle and outline back.
          const originalElement: LayerElement = {
            ...(updatedElement as LayerElement),
            maskPolygon: JSON.stringify(rotationDrag.originalPolygon),
            rotation: rotationDrag.originalRotation,
          };
          setTimeout(() => {
            pushToHistoryStack(originalElement);
            handleSaveElementChanges(updatedElement!, false);
          }, 0);
        }
        return prev;
      });
      setRotationDrag(null);
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
    };
  }, [rotationDrag, imageDims, pushToHistoryStack, handleSaveElementChanges]);

  const handleCreateLayer = async (type: "translation" | "sfx") => {
    if (!selectedPage) return;
    let targetLanguage: string | null = null;
    if (type === "translation") {
      targetLanguage = prompt(
        "Enter target language code (e.g. en, es, fr):",
        "en",
      );
      if (!targetLanguage) return;
    }

    try {
      const res = await safeFetch(`/api/pages/${selectedPage.id}/layers`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: JSON.stringify({
          type,
          targetLanguage: targetLanguage ? targetLanguage.toLowerCase() : null,
          visible: true,
          zOrder: layers.length,
        }),
      });

      if (!res.ok) throw new Error("Failed to create layer");

      const newLayer = await res.json();
      setLayers((prev) => [...prev, { layer: newLayer, elements: [] }]);
      setActiveLayerId(newLayer.id);
      refreshLayerHistoryRef.current();
    } catch (err) {
      console.error(err);
      alert("Error creating layer.");
    }
  };

  const handleCreateTranslationLayer = () => handleCreateLayer("translation");
  const handleCreateSfxLayer = () => handleCreateLayer("sfx");

  const handleAddNewElement = async (type: "text" | "mask") => {
    if (!activeLayerId) {
      alert("Please select or create an active layer first.");
      return;
    }

    try {
      const res = await safeFetch(`/api/layers/${activeLayerId}/elements`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: JSON.stringify({
          text: type === "text" ? "New Text" : "",
          font: "Comic Neue",
          size: 16.0,
          autoSize: false,
          maxWidth: type === "text" ? 150 : 100,
          maxHeight: type === "text" ? 80 : 100,
          wordWrap: type === "mask",
          rotation: 0.0,
          x: 100.0,
          y: 100.0,
          visible: true,
          backgroundColor: type === "mask" ? "#ffffff" : null,
          textColor: type === "text" ? "#000000" : null,
          fontWeight: "normal",
          fontStyle: "normal",
        }),
      });

      if (!res.ok) throw new Error("Failed to create layer element");

      const newElement = await res.json();
      const elementWithFlag = { ...newElement, isLayerElement: true };

      setLayers((prevLayers) =>
        prevLayers.map((l) => {
          if (l.layer.id === activeLayerId) {
            return {
              ...l,
              elements: [...l.elements, elementWithFlag],
            };
          }
          return l;
        }),
      );

      setSelectedItem(elementWithFlag);
      renderCurrentPage();
    } catch (err) {
      console.error(err);
      alert("Error creating layer element.");
    }
  };

  const handleDeletePage = React.useCallback(
    async (pageId: string) => {
      try {
        const response = await safeFetch(`/api/pages/${pageId}`, {
          method: "DELETE",
          headers: { Authorization: `Bearer ${user.token}` },
        });
        if (!response.ok) throw new Error("Failed to delete page");
        showToast("Page deleted successfully", "success");

        const remainingPages = pages.filter((p) => p.id !== pageId);
        if (remainingPages.length === 0) {
          navigate(
            `/chapters/${selectedChapter?.id}/${toSlug(selectedChapter?.title || "chapter")}`,
          );
        } else if (selectedPage?.id === pageId) {
          const deletedPageIndex = pages.findIndex((p) => p.id === pageId);
          const nextTargetIndex =
            deletedPageIndex < remainingPages.length
              ? deletedPageIndex
              : remainingPages.length - 1;
          const newPageNumber = nextTargetIndex + 1;
          navigate(
            `/chapters/${selectedChapter?.id}/${toSlug(selectedChapter?.title || "chapter")}/reader/${newPageNumber}`,
            { replace: true },
          );
        }

        // Refresh pages
        await fetchPages();
      } catch (err: unknown) {
        console.error(err);
        showToast((err as Error).message || "Failed to delete page", "error");
      }
    },
    [
      fetchPages,
      showToast,
      user.token,
      pages,
      selectedChapter,
      selectedPage,
      navigate,
    ],
  );

  const handleChangePageNumber = React.useCallback(
    async (pageId: string, newNumber: number) => {
      try {
        const response = await safeFetch(`/api/pages/${pageId}/number`, {
          method: "PATCH",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${user.token}`,
          },
          body: JSON.stringify({ newNumber }),
        });
        if (!response.ok) throw new Error("Failed to update page number");
        showToast("Page number updated successfully", "success");

        // Update state atomically by re-fetching pages
        await fetchPages();

        // Smooth Navigation to the new URL if we moved the current page
        if (selectedPage?.id === pageId) {
          const targetPageNumber = newNumber === 0 ? totalPageCount : newNumber;
          navigate(
            `/chapters/${selectedChapter?.id}/${toSlug(selectedChapter?.title || "chapter")}/reader/${targetPageNumber}`,
            { replace: true },
          );
        }
      } catch (err: unknown) {
        console.error(err);
        showToast(
          (err as Error).message || "Failed to update page number",
          "error",
        );
      }
    },
    [
      fetchPages,
      showToast,
      navigate,
      selectedPage,
      selectedChapter,
      user.token,
      totalPageCount,
    ],
  );

  const handleDeleteElement = async (elementId: string) => {
    // Tracker R7: a patch delete is one undo step, so it needs no confirmation.
    const patch = layers
      .flatMap((l) => l.elements)
      .find((el) => el.id === elementId && isPatchElement(el));
    if (patch) {
      if (await deletePatchElement(patch)) {
        setUndoStack((prev) => [
          ...prev.slice(-49),
          { ...patch, op: "delete" },
        ]);
        setRedoStack([]);
        showToast("Patch deleted. Undo brings it back.", "success");
      }
      return;
    }
    setConfirmModal({
      isOpen: true,
      title: "Delete Element",
      message: "Are you sure you want to delete this element?",
      confirmText: "Delete",
      isDangerous: true,
      onConfirm: async () => {
        closeConfirm();
        try {
          const res = await safeFetch(`/api/layer-elements/${elementId}`, {
            method: "DELETE",
            headers: {
              Authorization: `Bearer ${user.token}`,
            },
          });

          if (res.ok) {
            dropPendingEdit(elementId);
            setLayers((prevLayers) =>
              prevLayers.map((l) => ({
                ...l,
                elements: l.elements.filter((el) => el.id !== elementId),
              })),
            );
            setSelectedItem(null);
            renderCurrentPage();
            showToast("Element deleted successfully", "success");
          } else if (res.status === 403) {
            showToast(
              "You don't have permission to delete this element.",
              "error",
            );
          } else {
            showToast("Failed to delete layer element", "error");
          }
        } catch (err) {
          console.error(err);
          showToast("Error deleting layer element.", "error");
        }
      },
    });
  };

  const handleLaunchEyeDropper = async (
    targetField: "backgroundColor" | "textColor" = "backgroundColor",
  ) => {
    if (!selectedItem || !selectedItem.isLayerElement) {
      alert("Please select a mask or text element first.");
      return;
    }

    const win = window as unknown as {
      EyeDropper?: new () => {
        open(): Promise<{ sRGBHex: string }>;
      };
    };

    if (typeof win.EyeDropper === "undefined") {
      alert(
        "EyeDropper API is not supported in this browser. Please use the color input in the Element Inspector.",
      );
      return;
    }

    const eyeDropper = new win.EyeDropper();
    try {
      const result = await eyeDropper.open();
      const color = result.sRGBHex;
      handleUpdateSelectedElement({ [targetField]: color });
    } catch (err) {
      console.error("EyeDropper failed or cancelled:", err);
    }
  };

  // A region-redo overlay owns the visibility of the element it replaced: switching the overlay
  // off restores that element server-side, and deleting it restores it permanently. Neither shows
  // up in the optimistic local update, which only touches the overlay's own `visible` flag — so
  // without this the bubble reads blank until a full reload. Bust the cache and let the page
  // reload, the same way a completed job does.
  const isRedoOverlay = (layer: Layer) =>
    (layer.metadataJson as { overlay?: boolean } | undefined)?.overlay === true;

  const refreshAfterOverlayChange = useCallback(() => {
    if (!selectedPage) return;
    pageDetailsCache.current.delete(selectedPage.id);
    pageDetailsCache.current.delete(selectedPage.imageId);
    prefetchQueue.current.delete(selectedPage.id);
    cacheEpochRef.current += 1;
    Promise.resolve().then(() => {
      setCacheEpoch(cacheEpochRef.current);
      setLoadedImageId(null);
    });
  }, [selectedPage]);

  /**
   * F3 (#178): add, rename, group and merge layers. Each is one server request that changes the
   * page in one transaction; the editor then reloads the page's layers, since a merge moves
   * elements and a group can bring back text a redo overlay hid.
   */
  const layerRequest = useCallback(
    async (url: string, method: string, body?: unknown) => {
      const res = await safeFetch(url, {
        method,
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      if (!res.ok) {
        let detail = "";
        try {
          detail = ((await res.json()) as { detail?: string }).detail ?? "";
        } catch {
          // a body that is not JSON says nothing more
        }
        throw new Error(detail || `HTTP ${res.status}`);
      }
      const text = await res.text();
      return text ? (JSON.parse(text) as Record<string, unknown>) : {};
    },
    [user.token],
  );

  const afterLayerChange = useCallback(() => {
    refreshAfterOverlayChange();
    renderCurrentPage();
  }, [refreshAfterOverlayChange, renderCurrentPage]);

  const selectedPageId = selectedPage?.id;
  const selectedPageIdRef = useRef(selectedPageId);
  useEffect(() => {
    selectedPageIdRef.current = selectedPageId;
  }, [selectedPageId]);
  const refreshLayerHistory = useCallback(async () => {
    if (!selectedPageId) {
      setLayerHistory(null);
      return;
    }
    try {
      const res = await safeFetch(
        `/api/pages/${selectedPageId}/layer-history`,
        { headers: { Authorization: `Bearer ${user.token}` } },
      );
      if (!res.ok) return;
      const history = (await res.json()) as LayerHistory;
      // A page change while this was in flight answers for the old page.
      if (selectedPageIdRef.current === selectedPageId)
        setLayerHistory(history);
    } catch {
      // The buttons keep what they last showed; a click re-checks on the server anyway.
    }
  }, [selectedPageId, user.token]);
  useEffect(() => {
    Promise.resolve().then(refreshLayerHistory);
  }, [refreshLayerHistory, cacheEpoch]);
  useEffect(() => {
    refreshLayerHistoryRef.current = () => void refreshLayerHistory();
  }, [refreshLayerHistory]);

  const stepLayerHistory = useCallback(
    async (which: "undo" | "redo") => {
      if (!selectedPageId) return;
      // Pending text edits go first, so the server's "edited since" check sees them (CodeRabbit
      // on #253 and #254).
      if (!(await savePendingEditsFirst(which))) return;
      try {
        const result = (await layerRequest(
          `/api/pages/${selectedPageId}/layer-history/${which}`,
          "POST",
        )) as LayerHistory;
        setLayerHistory(result);
        pruneElementUndoRef.current = true;
        showToast(
          `${which === "undo" ? "Undid" : "Redid"}: ${result.applied ?? "layer action"}.`,
          "success",
        );
        afterLayerChange();
      } catch (err) {
        showError(`Could not ${which}: ${(err as Error).message}`);
        void refreshLayerHistory();
      }
    },
    [
      selectedPageId,
      savePendingEditsFirst,
      layerRequest,
      showToast,
      showError,
      afterLayerChange,
      refreshLayerHistory,
    ],
  );

  useEffect(() => {
    if (!pruneElementUndoRef.current) return;
    // Wait for the reloaded layers, not the empty list shown while they load.
    if (!selectedPageId || loadedImageId !== selectedPageId) return;
    pruneElementUndoRef.current = false;
    const present = new Set(
      layers.flatMap(({ elements }) => elements.map((el) => el.id)),
    );
    const keep = (stack: UndoEntry[]) =>
      stack.filter((entry) => present.has(splitStep(entry)[0].id));
    Promise.resolve().then(() => {
      setUndoStack(keep);
      setRedoStack(keep);
    });
  }, [layers, loadedImageId, selectedPageId]);

  const topZOrder = () =>
    layers.reduce((top, l) => Math.max(top, l.layer.zOrder), 0) + 1;

  const handleDeleteHiddenTexts = useCallback(
    async (layerId: string) => {
      try {
        const result = await layerRequest(
          `/api/layers/${layerId}/delete-hidden-texts`,
          "POST",
        );
        showToast(`Deleted ${result.deleted ?? 0} hidden texts.`, "success");
        afterLayerChange();
      } catch (err) {
        showError(
          `Could not delete the hidden texts: ${(err as Error).message}`,
        );
      }
    },
    [layerRequest, showToast, showError, afterLayerChange],
  );

  const layerActions: LayerActions = {
    addLayer: async (type) => {
      if (type === "translation" || type === "sfx") {
        await handleCreateLayer(type);
        return;
      }
      if (!selectedPage) return;
      try {
        await layerRequest(`/api/pages/${selectedPage.id}/layers`, "POST", {
          type,
          visible: true,
          zOrder: topZOrder(),
          name: type === "group" ? "Group" : "Patches",
        });
        afterLayerChange();
      } catch (err) {
        showError(`Could not add the layer: ${(err as Error).message}`);
      }
    },
    renameLayer: async (layerId, name) => {
      try {
        await layerRequest(`/api/layers/${layerId}`, "PUT", { name });
        void refreshLayerHistory();
        setLayers((prev) =>
          prev.map((l) =>
            l.layer.id === layerId
              ? {
                  ...l,
                  layer: {
                    ...l.layer,
                    metadataJson: {
                      ...(l.layer.metadataJson ?? {}),
                      layer_name: name,
                    },
                  },
                }
              : l,
          ),
        );
      } catch (err) {
        showError(`Could not rename the layer: ${(err as Error).message}`);
      }
    },
    setLayerGroup: async (layerId, groupId) => {
      try {
        await layerRequest(`/api/layers/${layerId}`, "PUT", {
          parentId: groupId,
        });
        afterLayerChange();
      } catch (err) {
        showError(`Could not move the layer: ${(err as Error).message}`);
      }
    },
    groupLayers: async (layerIds, name) => {
      if (!selectedPage || !layerIds.length) return;
      try {
        await layerRequest(`/api/pages/${selectedPage.id}/layers`, "POST", {
          type: "group",
          visible: true,
          zOrder: topZOrder(),
          name,
          childIds: layerIds,
        });
        afterLayerChange();
      } catch (err) {
        showError(`Could not group the layers: ${(err as Error).message}`);
      }
    },
    mergeLayers: async (layerIds) => {
      if (!selectedPage || layerIds.length < 2) return;
      if (!(await savePendingEditsFirst("merge"))) return;
      try {
        const result = await layerRequest(
          `/api/pages/${selectedPage.id}/layers/merge`,
          "POST",
          { layerIds },
        );
        afterLayerChange();
        const hidden = Number(result.hiddenTexts ?? 0);
        const regions = Number(result.hiddenRegions ?? 0);
        const target = (result.layer as { id?: string } | undefined)?.id;
        if (hidden > 0 && target) {
          // D2 (owner, 2026-10-07): say that the lower text is now hidden, and offer to delete it.
          showActionInfo(
            `Merged ${layerIds.length} layers. ${regions} ${regions === 1 ? "region" : "regions"} had text on more than one; the lower text is hidden in the merged layer.`,
            {
              action: {
                label: "Delete hidden texts",
                onClick: () => void handleDeleteHiddenTexts(target),
              },
            },
          );
        } else {
          showToast(`Merged ${layerIds.length} layers.`, "success");
        }
      } catch (err) {
        showError(`Could not merge: ${(err as Error).message}`);
      }
    },
    deleteHiddenTexts: handleDeleteHiddenTexts,
    undoLayerAction: () => void stepLayerHistory("undo"),
    redoLayerAction: () => void stepLayerHistory("redo"),
    refreshLayerHistory: () => void refreshLayerHistory(),
    ungroup: async (groupId) => {
      try {
        await layerRequest(`/api/layers/${groupId}`, "DELETE");
        afterLayerChange();
      } catch (err) {
        showError(`Could not ungroup: ${(err as Error).message}`);
      }
    },
  };

  const handleToggleLayerVisibility = async (layerId: string) => {
    const layerData = layers.find((l) => l.layer.id === layerId);
    if (!layerData) return;
    const nextVisible = !layerData.layer.visible;

    // Optimistic local update
    setLayers((prev) =>
      prev.map((l) => {
        if (l.layer.id === layerId) {
          if (nextVisible && cleanScanlationView && l.layer.type === "ocr") {
            setManuallyShownOcrLayers((prevShown) => {
              const nextShown = new Set(prevShown);
              nextShown.add(layerId);
              return nextShown;
            });
          }
          return { ...l, layer: { ...l.layer, visible: nextVisible } };
        }
        return l;
      }),
    );

    // Persist to backend
    try {
      const res = await safeFetch(`/api/layers/${layerId}`, {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: JSON.stringify({ visible: nextVisible }),
      });
      // A group's switch re-applies the overlays of every layer in it on the server, which
      // can show or hide text on other layers, so reload them too.
      if (isRedoOverlay(layerData.layer) || isGroupLayer(layerData.layer)) {
        refreshAfterOverlayChange();
      }
      if (res.ok) renderCurrentPage();
    } catch (err) {
      console.error("Failed to persist layer visibility toggle:", err);
    }
  };

  const handleDeleteLayer = (layerId: string) => {
    setConfirmModal({
      isOpen: true,
      title: "Delete Layer",
      message:
        "Are you sure you want to delete this layer? You can bring it back with the layer Undo button.",
      confirmText: "Delete Layer",
      isDangerous: true,
      onConfirm: async () => {
        closeConfirm();
        // The layer's pending text edits are saved first, so its undo brings them back with it;
        // left queued, each retry met a 404 and a fresh error toast (#264).
        if (!(await savePendingEditsFirst("delete the layer"))) return;
        try {
          const res = await safeFetch(`/api/layers/${layerId}`, {
            method: "DELETE",
            headers: {
              Authorization: `Bearer ${user.token}`,
            },
          });

          if (res.ok) {
            const deleted = layers.find((l) => l.layer.id === layerId);
            setLayers((prev) => prev.filter((l) => l.layer.id !== layerId));
            if (deleted && isRedoOverlay(deleted.layer)) {
              refreshAfterOverlayChange();
            }
            renderCurrentPage();
            refreshLayerHistoryRef.current();
            showToast("Layer deleted successfully", "success");
          } else if (res.status === 403) {
            showToast(
              "You don't have permission to delete this layer.",
              "error",
            );
          } else {
            showToast("Failed to delete layer", "error");
          }
        } catch (err) {
          console.error(err);
          showToast("Error deleting layer", "error");
        }
      },
    });
  };

  /** Clones a layer: shifts all layers above it up by +1 zOrder, creates a copy at source+1,
   *  clones all elements with fresh UUIDs, then hides the source as a backup. */
  const handleCloneLayer = async (layerId: string) => {
    const sourceLayerData = layers.find((l) => l.layer.id === layerId);
    if (!sourceLayerData || !selectedPage) return;

    // Use a strict sequential index for reliable zOrder shifting
    const sorted = [...layers].sort((a, b) => a.layer.zOrder - b.layer.zOrder);
    const sourceIndex = sorted.findIndex((l) => l.layer.id === layerId);
    if (sourceIndex === -1) return;

    const sourceLayer = sourceLayerData.layer;
    const sourceElements = sourceLayerData.elements;
    const newZOrder = sourceIndex + 1;

    try {
      // Step 1: Shift layers above source up by +1 and fix any gaps (one layer undo step, F4)
      const batch = newLayerOpBatch();
      for (let i = 0; i < sorted.length; i++) {
        const lData = sorted.at(i);
        if (!lData) continue;
        const targetZOrder = i > sourceIndex ? i + 1 : i;
        if (lData.layer.zOrder !== targetZOrder) {
          await safeFetch(`/api/layers/${lData.layer.id}`, {
            method: "PUT",
            headers: {
              "Content-Type": "application/json",
              Authorization: `Bearer ${user.token}`,
              "X-Layer-Op-Batch": batch,
            },
            body: JSON.stringify({ zOrder: targetZOrder }),
          });
        }
      }

      // Compute new cloned layer name
      const getLayerName = (l: Layer) => {
        if (typeof l.metadataJson?.layer_name === "string")
          return l.metadataJson.layer_name;
        if (l.type === "translation")
          return `Translation (${l.targetLanguage?.toUpperCase() || "EN"})`;
        if (l.type === "sfx") return "SFX Layer";
        if (l.type === "ocr") return "OCR Layer";
        if (isInpaintingLayer(l)) return "Inpainting";
        return `Layer (${l.type})`;
      };
      const originalName = getLayerName(sourceLayer);
      const baseName = originalName.replace(/\s*\(Copy#\d+\)$/, "");
      const copyCount = layers.filter((l) =>
        getLayerName(l.layer).startsWith(baseName),
      ).length;
      const newLayerName = `${baseName} (Copy#${copyCount})`;

      // Step 3: Create the new cloned layer at newZOrder
      const createRes = await safeFetch(
        `/api/pages/${selectedPage.id}/layers`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${user.token}`,
          },
          body: JSON.stringify({
            type: sourceLayer.type,
            targetLanguage: sourceLayer.targetLanguage,
            visible: true,
            zOrder: newZOrder,
            metadataJson: { layer_name: newLayerName },
          }),
        },
      );
      if (!createRes.ok) throw new Error("Failed to create cloned layer");
      const newLayer: Layer = await createRes.json();

      // Step 4: Clone each element — POST without IDs so the DB assigns fresh UUIDs
      const clonedElements: LayerElement[] = [];
      for (const el of sourceElements) {
        const cloneRes = await safeFetch(
          `/api/layers/${newLayer.id}/elements`,
          {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              Authorization: `Bearer ${user.token}`,
            },
            body: JSON.stringify({
              text: el.text,
              font: el.font,
              size: el.size,
              autoSize: el.autoSize,
              maxWidth: el.maxWidth,
              maxHeight: el.maxHeight,
              wordWrap: el.wordWrap,
              rotation: el.rotation,
              x: el.x,
              y: el.y,
              visible: el.visible,
              backgroundColor: el.backgroundColor,
              textColor: el.textColor,
              fontWeight: el.fontWeight,
              fontStyle: el.fontStyle,
              boxShape: el.boxShape,
              maskPolygon: el.maskPolygon,
              regionId: el.regionId,
              // Tracker R7: a patch copy draws the same patch.
              cleanupRef: el.cleanupRef ?? undefined,
              opacity: el.opacity ?? undefined,
              // F1: a copy of a patch its text hid stays tied to that text.
              hiddenWithText: el.hiddenWithText === true,
              // id intentionally omitted — fresh UUIDs, standalone copies
            }),
          },
        );
        if (cloneRes.ok) {
          const clonedEl: LayerElement = await cloneRes.json();
          clonedElements.push({
            ...clonedEl,
            isLayerElement: true,
          } as LayerElement);
        }
      }

      // Step 5: Hide source layer as a backup
      await safeFetch(`/api/layers/${sourceLayer.id}`, {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${user.token}`,
        },
        body: JSON.stringify({ visible: false }),
      });

      // Step 6: Refresh local UI state atomically
      setLayers((prev) => {
        // Enforce same sorted sequential ordering in UI state
        const currentSorted = [...prev].sort(
          (a, b) => a.layer.zOrder - b.layer.zOrder,
        );
        const updated = currentSorted.map((l, i) => {
          const targetZOrder = i > sourceIndex ? i + 1 : i;
          let visible = l.layer.visible;
          if (l.layer.id === sourceLayer.id) {
            visible = false; // Hide source layer
          }
          return { ...l, layer: { ...l.layer, zOrder: targetZOrder, visible } };
        });
        // Insert the new cloned layer, then sort by zOrder so the UI renders at the
        // correct position immediately (without needing a page refresh).
        updated.push({
          layer: { ...newLayer, isLayerElement: false } as unknown as Layer & {
            isLayerElement?: boolean;
          },
          elements: clonedElements,
        });
        return updated.sort((a, b) => a.layer.zOrder - b.layer.zOrder);
      });

      // Make the cloned layer active
      setActiveLayerId(newLayer.id);
      refreshLayerHistoryRef.current();
    } catch (err) {
      console.error("Clone layer failed:", err);
      alert("Error cloning layer. Please try again.");
    }
  };

  // --- EXPORT HANDLERS ---
  const handleExportPng = useCallback(() => {
    if (!selectedPage) return;

    // Tracker R1 (2026-09-17): the exported PNG is the page's current immutable render artifact —
    // the same pixels the browser renderer drew for QA — not a Canvas re-drawing of the layers.
    // Until then this function was a third typography implementation; see
    // docs/output-quality-architecture-decisions.md §1a. A page whose current revision has no
    // finished render is reported as such rather than exported from something else.
    const doExport = async () => {
      const fetchRendered = () =>
        safeFetch(`/api/pages/${selectedPage.id}/rendered`, {
          // Bypass artifacts cached by older servers at this stable current-render URL.
          cache: "no-store",
          headers: { Authorization: `Bearer ${user.token}` },
        });
      let res = await fetchRendered();
      if (res.status === 409) {
        // Not rendered yet (or its render failed): render it now and wait, rather than telling
        // the user to come back later.
        const rendered = await requestRenderNow(selectedPage.id);
        if (rendered.ok) {
          res = await fetchRendered();
        } else {
          const body = (await rendered.json().catch(() => ({}))) as {
            error?: string;
          };
          showToast(
            rendered.status === 503
              ? "The renderer is busy; the page will be ready in a few seconds."
              : `This page could not be rendered: ${body.error ?? "unknown error"}`,
            "error",
          );
          return;
        }
      }
      if (res.status === 409) {
        const body = (await res.json().catch(() => ({}))) as {
          status?: string;
          revision?: number;
        };
        showToast(
          body.status === "failed"
            ? `The render for revision ${body.revision ?? "?"} failed; fix the page and it will re-render.`
            : "This page's render is still pending; try again in a few seconds.",
          "error",
        );
        return;
      }
      if (!res.ok) {
        throw new Error(
          `Rendered artifact request failed with status ${res.status}`,
        );
      }
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `page-${selectedPage.pageNumber}-export.png`;
      a.click();
      URL.revokeObjectURL(url);
    };

    const runExport = () => {
      doExport().catch((err) => {
        console.error("Export failed:", err);
        alert("Could not export this page. Check your connection, then retry.");
      });
    };

    if (dirtyElements.size > 0) {
      setConfirmModal({
        isOpen: true,
        title: "Unsaved Changes",
        message:
          "You have unsaved edits. Would you like to save them before exporting?",
        confirmText: "Save & Export",
        cancelText: "Export Anyway",
        isDangerous: false,
        onConfirm: async () => {
          closeConfirm();
          try {
            await saveAllPendingChanges();
            runExport();
          } catch (err) {
            console.error("Failed to save changes before export:", err);
          }
        },
        onCancel: () => {
          closeConfirm();
          runExport();
        },
      });
    } else {
      runExport();
    }
  }, [
    selectedPage,
    user,
    dirtyElements,
    saveAllPendingChanges,
    showToast,
    requestRenderNow,
  ]);

  const handleExportZip = useCallback(async () => {
    if (!selectedPage || !imgRef.current) return;

    const doExport = async () => {
      // See handleExportPng: `original.png` has to be the original, not the reading variant.
      const img = await loadOriginalImage(selectedPage.url, user.token);
      const W = imageDims.w;
      const H = imageDims.h;

      // See ensureFontsLoaded: canvas fillText does not itself trigger a web font load.
      await ensureFontsLoaded(layers.flatMap((l) => l.elements));

      const zip = new JSZip();

      // 1. original.png
      const origCanvas = document.createElement("canvas");
      origCanvas.width = W;
      origCanvas.height = H;
      const origCtx = origCanvas.getContext("2d")!;
      origCtx.drawImage(img, 0, 0, W, H);
      const origBlob = await new Promise<Blob>((res) =>
        origCanvas.toBlob((b) => res(b!), "image/png"),
      );
      zip.file("original.png", origBlob);

      // 2. Render and save mask/translation image files for each layer.
      //
      // project.json below still carries every layer including OCR, so a re-import is lossless --
      // `import_project` reads only that. These PNGs are the rasterised deliverable, and an OCR
      // layer has no business in one. See `isExportableLayer`.
      for (const lData of layers) {
        // Tracker R7: an Inpainting layer has no mask or text raster; its patches travel as the
        // content-addressed files below.
        if (!isExportableLayer(lData.layer) || isInpaintingLayer(lData.layer))
          continue;
        const layerId = lData.layer.id;

        // Draw mask for this specific layer
        const maskCanvas = document.createElement("canvas");
        maskCanvas.width = W;
        maskCanvas.height = H;
        const maskCtx = maskCanvas.getContext("2d")!;

        paintLayerMask(maskCtx, lData.elements);

        const maskBlob = await new Promise<Blob>((res) =>
          maskCanvas.toBlob((b) => res(b!), "image/png"),
        );
        zip.file(`layer-${layerId}-mask.png`, maskBlob);

        // Draw translation/text for this specific layer
        const textCanvas = document.createElement("canvas");
        textCanvas.width = W;
        textCanvas.height = H;
        const textCtx = textCanvas.getContext("2d")!;

        // #323: the same layout and paint as the render (page-scene ContentScene), so the layer
        // PNG is the render's text. `elementFit` and `elementLineBoxes` are what the editor and
        // the issues list use: the fitted box, the element's own size when auto-size is off, and
        // lines clamped to the fitted box. Then, per element, a stroke pass in its background
        // colour for every line before any fill, so no line's halo covers its neighbour.
        const measure: MeasureText = (font, text) => {
          textCtx.font = font;
          return textCtx.measureText(text).width;
        };
        lData.elements.forEach((el) => {
          if (!el.visible) return;
          const width = el.maxWidth || 100;
          const height = el.maxHeight || 100;
          const placed = elementFit(el, textBoxGeometry);
          const fSize = placed.fontSize;
          const lineBoxes = elementLineBoxes(el, placed, measure);
          const lines = placed.fit.lines;
          // AUDIT-R5: the glyphs turn with the element, polygon or not.
          textCtx.save();
          if (el.rotation) {
            const cx = el.x + width / 2;
            const cy = el.y + height / 2;
            textCtx.translate(cx, cy);
            textCtx.rotate((el.rotation * Math.PI) / 180);
            textCtx.translate(-cx, -cy);
          }
          textCtx.font = `${el.fontWeight || "normal"} ${el.fontStyle === "italic" ? "italic " : ""}${fSize}px ${fontFamilyList(el.font || "Comic Neue")}`;
          textCtx.textAlign = "center";
          textCtx.textBaseline = "middle";
          const at = (j: number) => {
            const box = lineBoxes[j];
            return [box.x + box.width / 2, box.y + box.height / 2] as const;
          };
          const outline = el.backgroundColor?.trim();
          if (outline) {
            textCtx.strokeStyle = outline;
            textCtx.lineWidth = Math.max(1, fSize * STROKE_WIDTH_RATIO);
            textCtx.lineJoin = "round";
            textCtx.lineCap = "round";
            lines.forEach((line, j) => textCtx.strokeText(line, ...at(j)));
          }
          textCtx.fillStyle = el.textColor || "#000000";
          lines.forEach((line, j) => textCtx.fillText(line, ...at(j)));
          textCtx.restore();
        });

        const textBlob = await new Promise<Blob>((res) =>
          textCanvas.toBlob((b) => res(b!), "image/png"),
        );
        zip.file(`layer-${layerId}-translation.png`, textBlob);
      }

      // 3. Tracker R7 (R7-D3): every patch and mask an Inpainting element draws, hidden history
      // included, as cleanup/<sha256>.png. The importer checks each name against its bytes.
      const cleanupShas = new Set(
        layers
          .flatMap((l) => l.elements)
          .flatMap((el) =>
            el.cleanupRef
              ? [el.cleanupRef.patchSha256, el.cleanupRef.maskSha256]
              : [],
          ),
      );
      for (const sha of cleanupShas) {
        zip.file(
          `cleanup/${sha}.png`,
          await fetchSceneAsset(selectedPage.id, sha, user.token),
        );
      }

      // 4. project.json
      let totalCostVal = 0.0;
      let unpricedCalls = 0;
      layers.forEach((lData) => {
        const { total, unpriced } = layerCosts(
          lData.layer.metadataJson as LayerCostMeta,
        );
        totalCostVal += total;
        unpricedCalls += unpriced;
      });

      const paintedIds = new Set(patches.map((patch) => patch.element.id));
      const projectData = {
        // F3 (#178): version 3 carries layer groups (`type: "group"` layers, `parentId`).
        schemaVersion: 3,
        pageNumber: selectedPage.pageNumber,
        imageId: selectedPage.imageId,
        dimensions: { width: W, height: H },
        totalCost: {
          estimated_cost: totalCostVal,
          display: formatCost(totalCostVal),
          currency: "USD",
          // Mirrors the server export: the total is only as complete as this says it is.
          unpricedCalls,
          complete: unpricedCalls === 0,
        },
        exportedAt: new Date().toISOString(),
        layers: layers.map((lData) => {
          return {
            id: lData.layer.id,
            type: lData.layer.type,
            targetLanguage: lData.layer.targetLanguage,
            visible: lData.layer.visible,
            zOrder: lData.layer.zOrder,
            parentId: lData.layer.parentId ?? null,
            metadataJson: lData.layer.metadataJson,
            elements: lData.elements.map((el) => ({
              id: el.id,
              text: el.text,
              font: el.font || "Comic Neue",
              size: el.size,
              autoSize: el.autoSize,
              x: el.x,
              y: el.y,
              maxWidth: el.maxWidth,
              maxHeight: el.maxHeight,
              rotation: el.rotation,
              // Tracker R7: an imported page has no regions to ask, so the region's verdicts
              // are baked in here. A patch on a shown layer is visible only if it is painted
              // now (R7-D4); hidden layers are history and keep what they had.
              visible:
                el.cleanupRef && isLayerShown(lData.layer, layers)
                  ? paintedIds.has(el.id)
                  : el.visible,
              wordWrap: el.wordWrap,
              backgroundColor: el.backgroundColor,
              textColor: el.textColor,
              fontWeight: el.fontWeight || "normal",
              fontStyle: el.fontStyle || "normal",
              isManuallyEdited: el.isManuallyEdited || false,
              boxShape: el.boxShape || "rectangular",
              // G4: the polygon is the shape the text is fitted into, never a plate (no region's
              // text has had a flat plate since 2026-10-02). The importer keeps it as it is.
              maskPolygon: el.maskPolygon,
              regionId: el.regionId,
              qaStatus: el.region?.qaStatus,
              qaScore: el.region?.qaScore,
              qaFeedback: el.region?.qaFeedback,
              ...(el.cleanupRef
                ? {
                    cleanupRef: el.cleanupRef,
                    opacity: el.opacity ?? null,
                    // #237: so showing the region's text after an import still brings it back.
                    hiddenWithText: el.hiddenWithText === true,
                  }
                : {}),
            })),
          };
        }),
      };
      zip.file("project.json", JSON.stringify(projectData, null, 2));

      // Generate and download zip
      const zipBlob = await zip.generateAsync({ type: "blob" });
      const url = URL.createObjectURL(zipBlob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `page-${selectedPage.pageNumber}-layers.zip`;
      a.click();
      URL.revokeObjectURL(url);
    };

    // Mirrors handleExportPng: fetching the original can fail, and not every call site below
    // is inside a try.
    const runExport = () =>
      doExport().catch((err) => {
        console.error("Export failed:", err);
        alert("Could not export this page. Check your connection, then retry.");
      });

    if (dirtyElements.size > 0) {
      setConfirmModal({
        isOpen: true,
        title: "Unsaved Changes",
        message:
          "You have unsaved edits. Would you like to save them before exporting?",
        confirmText: "Save & Export",
        cancelText: "Export Anyway",
        isDangerous: false,
        onConfirm: async () => {
          closeConfirm();
          try {
            await saveAllPendingChanges();
            await runExport();
          } catch (err) {
            console.error("Failed to save changes before export:", err);
          }
        },
        onCancel: async () => {
          closeConfirm();
          await runExport();
        },
      });
    } else {
      await runExport();
    }
  }, [
    selectedPage,
    user,
    imageDims,
    // AUDIT-R1: an export must use the inset in force now, not the one captured when this
    // callback was last built, or a settings change would apply to the reader and not the file.
    textBoxGeometry,
    layers,
    patches,
    dirtyElements,
    saveAllPendingChanges,
  ]);

  // --- STABLE NAVIGATOR CALLBACK ---
  // Bounded by the chapter's true page count, not by how much has been fetched so far —
  // pages 1-25 being loaded must not stop navigation to page 26 of a 30-page chapter. The
  // fetch for whatever isn't loaded yet happens in the "ensure the target page is loaded"
  // effect below, keyed off the URL this pushes.
  const navigateToPage = useCallback(
    (num: number) => {
      if (num >= 1 && num <= totalPageCount && selectedChapter) {
        const slugPart = selectedChapter.title
          ? `${toSlug(selectedChapter.title)}/`
          : `chapter-${selectedChapter.chapterNumber}/`;
        navigate(`/chapters/${selectedChapter.id}/${slugPart}reader/${num}`);
      }
    },
    [totalPageCount, selectedChapter, navigate],
  );

  // --- FETCH-PAST-THE-BATCH: navigating beyond what's loaded triggers the next fetch ---
  // The 25-page fetch window is a batch size, not a navigation limit. Without this, "next"
  // from the last loaded page would silently do nothing once `navigateToPage`'s own bound
  // stops rejecting it (it now only rejects truly out-of-range numbers).
  useEffect(() => {
    if (!ensurePageLoaded) return;
    if (curPageNum < 1 || curPageNum > totalPageCount) return;
    const alreadyLoaded = pages.some((p) => p.pageNumber === curPageNum);
    if (alreadyLoaded) return;
    ensurePageLoaded(curPageNum - 1);
  }, [curPageNum, totalPageCount, pages, ensurePageLoaded]);

  // --- KEYBOARD WRITER EFFECT ---
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      if (
        target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable
      ) {
        return;
      }

      if (e.key === "ArrowRight" || e.key.toLowerCase() === "d") {
        navigateToPage(curPageNum + 1);
      } else if (e.key === "ArrowLeft" || e.key.toLowerCase() === "a") {
        navigateToPage(curPageNum - 1);
      } else if (e.key === "Escape") {
        setSelectedItem(null);
        setActiveRegion(null);
      } else if (
        (e.key === "j" || e.key === "k") &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey
      ) {
        // Step through the page's open issues, as the Review tab says.
        handleStepIssue(e.key === "j" ? 1 : -1);
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [curPageNum, navigateToPage, handleStepIssue]);

  // --- PANNING / DRAGGING WORKSPACE ---
  // The mask editor's panel and its Select menu are React portals rendered from inside the canvas,
  // so their events bubble to these handlers through the React tree although they sit outside the
  // canvas in the DOM. Dragging the brush-size slider used to pan the page (2026-10-01).
  const fromOutsideCanvas = (e: React.SyntheticEvent) =>
    !e.currentTarget.contains(e.target as Node);

  const handleMouseDownCanvas = (e: React.MouseEvent) => {
    if (fromOutsideCanvas(e)) return;
    if (interactionMode !== "none") return;
    if (e.button !== 0) return; // Only left click
    if (draggedElement) return;
    if (
      (e.target as HTMLElement).closest(".svg-ocr-box") ||
      (e.target as HTMLElement).closest(".svg-conv-box") ||
      (e.target as HTMLElement).closest("[data-ocr-fragment]") ||
      (e.target as HTMLElement).closest(".bubble-popover") ||
      (e.target as HTMLElement).closest(".floating-reader-toolbar") ||
      (e.target as HTMLElement).closest(".vertical-zoom-toolbar") ||
      (e.target as HTMLElement).closest(".delete-page-btn") ||
      (e.target as HTMLElement).closest(".reorder-controls")
    ) {
      return;
    }
    setIsDraggingCanvas(true);
    dragStart.current = { x: e.clientX - pan.x, y: e.clientY - pan.y };
    initialTouchPos.current = { x: e.clientX, y: e.clientY };
    hasMoved.current = false;
  };

  const movePanLive = (x: number, y: number) => {
    livePanRef.current = { x, y };
    if (panFrameRef.current !== null) return;
    panFrameRef.current = requestAnimationFrame(() => {
      panFrameRef.current = null;
      const live = livePanRef.current;
      const wrapper = canvasWrapperRef.current;
      if (live && wrapper) {
        wrapper.style.transform = `translate(${live.x}px, ${live.y}px) scale(${zoom})`;
      }
    });
  };
  const commitLivePan = () => {
    if (panFrameRef.current !== null) {
      cancelAnimationFrame(panFrameRef.current);
      panFrameRef.current = null;
    }
    const live = livePanRef.current;
    livePanRef.current = null;
    if (live) setPan(live);
  };

  const handleMouseMoveCanvas = (e: React.MouseEvent) => {
    if (!isDraggingCanvas) return;
    const dx = e.clientX - initialTouchPos.current.x;
    const dy = e.clientY - initialTouchPos.current.y;
    if (Math.sqrt(dx * dx + dy * dy) > 10) {
      hasMoved.current = true;
    }
    movePanLive(
      e.clientX - dragStart.current.x,
      e.clientY - dragStart.current.y,
    );
  };

  const handleMouseUpCanvas = () => {
    commitLivePan();
    setIsDraggingCanvas(false);
  };

  // --- TOUCH HANDLERS FOR TOUCH SCREENS ---
  const handleTouchStart = (e: React.TouchEvent) => {
    if (!isTouchScreen) return;
    if (fromOutsideCanvas(e)) return;

    // Ignore touch if inside interactive components
    const target = e.target as HTMLElement;
    if (
      target.closest(".svg-ocr-box") ||
      target.closest(".svg-conv-box") ||
      target.closest("[data-ocr-fragment]") ||
      target.closest(".bubble-popover") ||
      target.closest(".floating-reader-toolbar") ||
      target.closest(".vertical-zoom-toolbar") ||
      target.closest(".delete-page-btn") ||
      target.closest(".reorder-controls") ||
      // Element drag / reshape / rotation handles: these already have their
      // own onPointerDown handlers (handleElementDragStart, handleVertexDragStart,
      // handleRotationDragStart). Those call stopPropagation() on the pointerdown
      // event, but touchstart is a *separate* native event that still bubbles here
      // regardless — without this check, canvas panning would hijack the gesture
      // and the drag/reshape/rotate itself would never visibly happen on touch.
      target.closest(".element-drag-handle") ||
      target.closest(".reshape-vertex-handle") ||
      target.closest(".reshape-rotation-handle")
    ) {
      return;
    }

    // While actively dragging or reshaping the selected element, don't let a
    // stray touch anywhere else on the canvas start panning either — the
    // whole point of these modes is to manipulate the one selected element.
    if (interactionMode !== "none") {
      return;
    }

    if (e.touches.length === 2) {
      // Settle a one-finger pan first: the pinch's zoom renders would otherwise write the
      // pre-drag `pan` back to the page, and the stale live offset would land on lift-off.
      commitLivePan();
      // Pinch zoom start
      const dx = e.touches[0].clientX - e.touches[1].clientX;
      const dy = e.touches[0].clientY - e.touches[1].clientY;
      touchStartDist.current = Math.sqrt(dx * dx + dy * dy);
      touchStartZoom.current = zoom;
      setIsDraggingCanvas(false);
    } else if (e.touches.length === 1) {
      // Single finger pan start
      setIsDraggingCanvas(true);
      dragStart.current = {
        x: e.touches[0].clientX - pan.x,
        y: e.touches[0].clientY - pan.y,
      };
      initialTouchPos.current = {
        x: e.touches[0].clientX,
        y: e.touches[0].clientY,
      };
      hasMoved.current = false;
    }
  };

  const handleTouchMove = (e: React.TouchEvent) => {
    if (!isTouchScreen) return;

    if (e.touches.length === 2 && touchStartDist.current !== null) {
      // Pinch zoom logic
      const dx = e.touches[0].clientX - e.touches[1].clientX;
      const dy = e.touches[0].clientY - e.touches[1].clientY;
      const dist = Math.sqrt(dx * dx + dy * dy);
      if (touchStartDist.current > 0) {
        const factor = dist / touchStartDist.current;
        const newZoom = touchStartZoom.current * factor;
        // Restrict zoom between 0.5 and 3.0
        setZoom(Math.max(0.5, Math.min(3.0, newZoom)));
      }
    } else if (e.touches.length === 1 && isDraggingCanvas) {
      // Single finger pan logic
      const dx = e.touches[0].clientX - initialTouchPos.current.x;
      const dy = e.touches[0].clientY - initialTouchPos.current.y;
      if (Math.sqrt(dx * dx + dy * dy) > 10) {
        hasMoved.current = true;
      }
      movePanLive(
        e.touches[0].clientX - dragStart.current.x,
        e.touches[0].clientY - dragStart.current.y,
      );
    }
  };

  const handleTouchEnd = (e: React.TouchEvent) => {
    if (!isTouchScreen) return;
    if (e.touches.length < 2) {
      touchStartDist.current = null;
    }
    if (e.touches.length === 0) {
      commitLivePan();
      setIsDraggingCanvas(false);
    }
  };

  const handleCanvasAreaClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!isTouchScreen) return;
    if (fromOutsideCanvas(e)) return;
    if (hasMoved.current) return; // Ignore clicks that were drags

    const target = e.target as HTMLElement;
    if (
      target.closest(".manga-canvas-wrapper") ||
      target.closest(".vertical-zoom-toolbar") ||
      target.closest(".reader-sidebar-nhentai") ||
      target.closest(".reader-navbar-nhentai") ||
      target.closest(".reader-footer-nhentai")
    ) {
      return;
    }

    const rect = e.currentTarget.getBoundingClientRect();
    const clickX = e.clientX - rect.left;
    const isLeftHalf = clickX < rect.width / 2;

    if (isLeftHalf) {
      navigateToPage(curPageNum - 1);
    } else {
      navigateToPage(curPageNum + 1);
    }
  };

  // --- HOVER POPUP HANDLERS ---
  const handleMouseEnterItem = useCallback((item: RenderItem) => {
    setActiveRegion(item.regions[0] || null);
  }, []);

  // --- BUBBLE/CONVERSATION UPDATES ---

  const [isReviewingRegion, setIsReviewingRegion] = useState(false);

  const handleRedoRegion = async (
    r: OcrRegion,
    forceType?: "ocr" | "translation",
    options?: RedoOptions,
  ) => {
    const type = forceType || (showTranslations ? "translation" : "ocr");
    const imageId = selectedPage?.imageId;
    // OCR never receives translation switches. Default redo sends neither; "No context" sends
    // bareContext, "Try another model" startAtFallback, the combined action both (§7).
    const redoOptions: RedoOptions =
      type === "translation"
        ? {
            ...(options?.bareContext ? { bareContext: true } : {}),
            ...(options?.startAtFallback ? { startAtFallback: true } : {}),
          }
        : {};
    const key = `${type}:${r.id}:${Date.now()}:${Math.random()}`;
    setPendingRedos((prev) => [
      ...prev,
      { key, regionId: r.id, type, options: redoOptions },
    ]);
    const release = () =>
      setPendingRedos((prev) => prev.filter((p) => p.key !== key));

    // Query parameters rather than a body: this posts without one, and the backend reads the
    // redo's switches off the query string.
    const query = new URLSearchParams({ type });
    if (redoOptions.bareContext) query.set("bareContext", "true");
    if (redoOptions.startAtFallback) query.set("startAtFallback", "true");

    // Wait for *this* redo's job, by the ID the backend returns once the row is inserted (see
    // waitForRedoJob): never the clock, "the latest job on the region" or a text diff.
    let result: RedoWaitResult;
    try {
      result = await waitForRedoJob({
        subscribe,
        start: async () => {
          const res = await safeFetch(
            `/api/ocr-regions/${r.id}/redo?${query.toString()}`,
            {
              method: "POST",
              headers: { Authorization: `Bearer ${user.token}` },
            },
          );
          if (!res.ok) throw new Error("Redo request failed");
          const body = (await res.json().catch(() => null)) as {
            jobId?: unknown;
          } | null;
          return {
            jobId: typeof body?.jobId === "string" ? body.jobId : null,
          };
        },
        fetchReceipt: async (jobId) => {
          const res = await safeFetch(`/api/jobs/${jobId}`, {
            headers: { Authorization: `Bearer ${user.token}` },
          });
          return res.ok ? ((await res.json()) as RedoJobUpdate) : null;
        },
        legacyMatch: (data) => redoJobSettled(data, r.id, type, imageId),
      });
    } catch (err) {
      console.error("Error redoing region:", err);
      release();
      showInfo(
        "Redo Failed",
        "Failed to start redo job. Nothing was changed.",
        "error",
      );
      return;
    }

    try {
      const finalRes = await safeFetch(`/api/images/${imageId}`, {
        headers: { Authorization: `Bearer ${user.token}` },
      });
      if (finalRes.ok) {
        const data = await finalRes.json();
        const regions: OcrRegion[] = data.ocrRegions || [];
        setOcrRegions(regions);
        setConversations(data.conversations || []);
        const freshRegion = regions.find((item) => item.id === r.id);
        if (freshRegion && activeRegion && activeRegion.id === r.id) {
          setActiveRegion(freshRegion);
        }
        // A redo that produced nothing leaves the previous text in place and the spinner just
        // stops, which looks like a redo that did nothing. Say what happened and whose decision it
        // was. Only after a translation redo: an OCR redo does not touch these columns.
        const notice =
          result.outcome === "done"
            ? redoOutcomeNotice(freshRegion, type, result.status)
            : null;
        if (notice) showInfo(notice.title, notice.message, "warning");
        // The issue is ticked off only once the refreshed region shows the redo worked; a failed
        // or declined redo keeps the issue open (§7).
        const worked =
          result.outcome === "done" &&
          result.status !== "FAILED" &&
          !!freshRegion &&
          (type === "ocr" ||
            (!freshRegion.translationFailed && notice === null));
        if (worked) {
          markRegionSettled(r.id);
          // Settled: back to the issue list, as the other resolutions do, rather than leaving the
          // finished region open (the page re-read keeps a region only while a redo waits on it).
          setSelectedItem((prev) =>
            prev?.id === `region-${r.id}` ? null : prev,
          );
        }
      }
    } catch (refreshErr) {
      console.error("Error refreshing after redo:", refreshErr);
    }
    release();
    announceReviewChange();
    if (result.outcome === "timeout") {
      showInfo(
        "Redo Still Running",
        "The redo has not reported back yet. It may still finish on its own — the page " +
          "refreshes when it does.",
        "info",
      );
    }
  };

  /** POST one of the review route's resolutions for a region. */
  const postRegionReview = async (
    r: OcrRegion,
    action: "reject" | "accept" | "keep_layout" | "mask" | "delete",
  ) => {
    const res = await safeFetch(`/api/ocr-regions/${r.id}/review`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${user.token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ action }),
    });
    if (!res.ok) throw new Error(`Review request failed (${res.status})`);
  };

  const REVIEW_ACTION_FAILED: Record<string, string> = {
    reject: "Could Not Keep the Original",
    accept: "Could Not Keep the Translation",
    mask: "Could Not Add the Mask",
    delete: "Could Not Delete",
    fit: "Could Not Shrink the Text",
    keep: "Could Not Keep the Region as It Is",
  };

  /** A quick resolution from the issues view. */
  const handleRegionAction = async (
    r: OcrRegion,
    action: IssueAction,
    element?: LayerElement,
  ) => {
    if (action === "redo-translation" || action === "redo-ocr") {
      await handleRedoRegion(r, action === "redo-ocr" ? "ocr" : "translation");
      return;
    }
    if (action === "try-another-model") {
      await handleRedoRegion(r, "translation", { startAtFallback: true });
      return;
    }
    // The card opens its own editor for these.
    if (action === "edit" || action === "edit-source") return;
    // Merge mode with the region and its balloon-mate already picked: the panel shows the order
    // and the joined block before anything is merged.
    if (action === "merge") {
      const mate = issues.find((i) => i.region.id === r.id)?.mergeWith;
      if (!mate) return;
      setMergeMode(true);
      setMergeSelection([r.id, mate.id]);
      setSelectedItem(null);
      setShowRightSidebar(true);
      return;
    }
    setIsReviewingRegion(true);
    try {
      if (action === "fit") {
        if (!element) return;
        await saveElementChanges(
          { ...element, autoSize: true },
          false,
          user.token,
          showToast,
          showError,
        );
      } else {
        await postRegionReview(r, action === "keep" ? "keep_layout" : action);
      }
      markRegionSettled(r.id);
      // Settled: move on to the next issue rather than leaving an empty inspector.
      const remaining = issues.filter((i) => i.region.id !== r.id);
      if (action !== "fit" && remaining.length > 0) {
        const after =
          remaining.find(
            (i) =>
              (i.region.bubbleReadingOrder ?? 0) > (r.bubbleReadingOrder ?? 0),
          ) ?? remaining[0];
        selectRegionForReview(after.region);
      } else if (action !== "fit") {
        setSelectedItem(null);
        setActiveRegion(null);
      }
      refreshAfterOverlayChange();
    } catch (err) {
      console.error("Review action failed:", err);
      showInfo(
        REVIEW_ACTION_FAILED[action] ?? "Could Not Update the Region",
        "The region was left as it was. Please try again.",
        "error",
      );
    } finally {
      setIsReviewingRegion(false);
    }
  };

  /** "Type translation": write the text into the region's row and clear its flag. */
  const handleSaveIssueTranslation = async (
    issue: RegionIssue,
    text: string,
  ) => {
    if (!issue.element) {
      showInfo(
        "No Translation Row",
        "This region has no translation row to write into yet. Redo its translation first.",
        "error",
      );
      return;
    }
    setIsReviewingRegion(true);
    try {
      await saveElementChanges(
        { ...issue.element, text, visible: true },
        false,
        user.token,
        showToast,
        showError,
      );
      await postRegionReview(issue.region, "accept");
      markRegionSettled(issue.region.id);
      refreshAfterOverlayChange();
    } catch (err) {
      console.error("Saving the typed translation failed:", err);
      showInfo(
        "Could Not Save the Translation",
        "Your text was not saved. Please try again.",
        "error",
      );
    } finally {
      setIsReviewingRegion(false);
    }
  };

  /** "Type source text": correct what OCR read, then translate the region again from it. */
  const handleSaveSourceText = async (issue: RegionIssue, text: string) => {
    setIsReviewingRegion(true);
    try {
      const res = await safeFetch(`/api/ocr-regions/${issue.region.id}`, {
        method: "PATCH",
        headers: {
          Authorization: `Bearer ${user.token}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ text }),
      });
      if (!res.ok)
        throw new Error(`Saving the source text failed (${res.status})`);
    } catch (err) {
      console.error("Saving the source text failed:", err);
      showInfo(
        "Could Not Save the Source Text",
        "The region was left as it was. Please try again.",
        "error",
      );
      return;
    } finally {
      setIsReviewingRegion(false);
    }
    await handleRedoRegion({ ...issue.region, text }, "translation");
  };

  /** Merge the picked fragments into one block; it is cleaned and translated again as a whole. */
  const handleConfirmMerge = async () => {
    if (!selectedPage || mergeSelection.length < 2) return;
    setIsMerging(true);
    try {
      const res = await safeFetch(
        `/api/pages/${selectedPage.id}/regions/merge`,
        {
          method: "POST",
          headers: {
            Authorization: `Bearer ${user.token}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({ regionIds: mergeSelection }),
        },
      );
      if (!res.ok) throw new Error(`Merge failed (${res.status})`);
      setMergeMode(false);
      setMergeSelection([]);
      showToast("Merged — cleaning and translating the new block", "success");
      refreshAfterOverlayChange();
    } catch (err) {
      console.error("Merge failed:", err);
      showInfo(
        "Could Not Merge",
        "The regions were left as they were. Please try again.",
        "error",
      );
    } finally {
      setIsMerging(false);
    }
  };

  const handleRedoPageOcr = async () => {
    if (!selectedPage) return;
    setIsRedoingPageOcr(true);
    try {
      const res = await safeFetch(
        // chapterId disambiguates which page to redo: the same image can back
        // pages in several chapters after a duplicate upload.
        `/api/images/${selectedPage.imageId}/redo?type=ocr` +
          (selectedChapter ? `&chapterId=${selectedChapter.id}` : ""),
        {
          method: "POST",
          headers: { Authorization: `Bearer ${user.token}` },
        },
      );
      if (res.ok) {
        showInfo(
          "Job Enqueued",
          "Page OCR & Translation redo job enqueued successfully.",
          "success",
        );
      } else {
        showInfo(
          "Enqueue Failed",
          "Failed to enqueue Page OCR redo job.",
          "error",
        );
      }
    } catch (err) {
      console.error(err);
      showInfo(
        "Error",
        "An error occurred while triggering the redo job.",
        "error",
      );
    } finally {
      setIsRedoingPageOcr(false);
    }
  };

  const handleRedoPageTranslation = async () => {
    if (!selectedPage) return;
    setIsRedoingPageTranslation(true);
    try {
      const res = await safeFetch(
        // chapterId disambiguates which page to redo: the same image can back
        // pages in several chapters after a duplicate upload.
        `/api/images/${selectedPage.imageId}/redo?type=translation` +
          (selectedChapter ? `&chapterId=${selectedChapter.id}` : ""),
        {
          method: "POST",
          headers: { Authorization: `Bearer ${user.token}` },
        },
      );
      if (res.ok) {
        showInfo(
          "Job Enqueued",
          "Page Translation redo job enqueued successfully.",
          "success",
        );
      } else {
        showInfo(
          "Enqueue Failed",
          "Failed to enqueue Page Translation redo job.",
          "error",
        );
      }
    } catch (err) {
      console.error(err);
      showInfo(
        "Error",
        "An error occurred while triggering the redo job.",
        "error",
      );
    } finally {
      setIsRedoingPageTranslation(false);
    }
  };

  // Page out-of-bounds protection: redirect to the first valid page only when the page
  // number is truly out of range, not merely unloaded — a page inside [1, totalPageCount]
  // that isn't in `pages` yet is exactly what the fetch-past-batch effect above is fetching,
  // and this used to redirect it straight back to page 1 before that fetch had a chance to
  // land, defeating navigation past the loaded batch entirely.
  useEffect(() => {
    if (!selectedChapter || totalPageCount === 0) return;
    const pageNum = pageNumber ? parseInt(pageNumber, 10) : 1;
    const outOfRange = pageNum < 1 || pageNum > totalPageCount;
    if (!outOfRange) return;

    const firstValidPage = pages[0]?.pageNumber || 1;
    const slugPart = selectedChapter.title
      ? `${toSlug(selectedChapter.title)}/`
      : "";
    navigate(
      `/chapters/${selectedChapter.id}/${slugPart}reader/${firstValidPage}`,
      { replace: true },
    );
  }, [totalPageCount, pages, pageNumber, selectedChapter, navigate]);

  const handleImgLoad = (e: React.SyntheticEvent<HTMLImageElement>) => {
    // Only a fallback now. If the API reported the original size, that wins — the element may be
    // showing a downscaled variant, whose naturalWidth would silently rescale every overlay.
    if (hasAuthoritativeDims.current) return;
    setImageDims({
      w: e.currentTarget.naturalWidth,
      h: e.currentTarget.naturalHeight,
    });
  };

  // Same-identity handlers for the memoised chrome around the canvas, so a render that only
  // moves the page (zoom, a drag, a hover) does not re-render the sidebars too.
  const rightSidebarHandlers = useStableCallbacks({
    onInpaintingLayerClick: handleInpaintingLayerClick,
    handleMoveLayer,
    handleCreateTranslationLayer,
    handleCreateSfxLayer,
    ...layerActions,
    handleToggleLayerVisibility,
    handleCloneLayer,
    handleDeleteLayer,
    handleAddNewElement,
    handleLaunchEyeDropper,
    handleRedoPageOcr,
    handleRedoPageTranslation,
    handleExportPng,
    handleExportZip,
    handleUndo,
    handleEnterReshapeMode,
    handleResetOutlineToBox,
    handleUpdateSelectedElement,
    handleSaveElementChanges,
    handleSetElementVisibility,
    handleDeleteElement,
    handleRedoRegion,
    onSelectIssue: handleSelectIssue,
    onStepIssue: handleStepIssue,
    handleRegionAction,
    handleSaveIssueTranslation,
    handleSaveSourceText,
    onToggleMergeMode: handleToggleMergeMode,
    onToggleMergeRegion: handleToggleMergeRegion,
    onConfirmMerge: handleConfirmMerge,
  });
  const chromeHandlers = useStableCallbacks({
    navigateToChapter: (chapter: Chapter) =>
      navigate(`/chapters/${chapter.id}/${toSlug(chapter.title || "chapter")}`),
    onBack: () =>
      navigate(
        `/chapters/${selectedChapter ? selectedChapter.id : ""}/${selectedChapter ? toSlug(selectedChapter.title || `chapter-${selectedChapter.chapterNumber}`) : ""}`,
      ),
    onToggleLeftSidebar: () => setShowLeftSidebar((prev) => !prev),
    onToggleRightSidebar: () => setShowRightSidebar((prev) => !prev),
    onReviewClick: handleReviewNext,
  });
  const navSegments = React.useMemo(
    () => [
      selectedSeries ? selectedSeries.title : "Series",
      `Ch. ${selectedChapter?.chapterNumber ?? "?"}`,
      `Page ${selectedPage?.pageNumber ?? "?"}`,
    ],
    [selectedSeries, selectedChapter?.chapterNumber, selectedPage?.pageNumber],
  );

  // Truly out of range (not just "not loaded yet") — matches the redirect effect above, and
  // exists to cover the one render before that effect's `navigate` takes hold. A page that's
  // in range but simply hasn't arrived from its batch yet falls through to the generic
  // "Loading page..." state below instead, since it does exist and is on its way.
  const pageOutOfRange =
    totalPageCount > 0 && (curPageNum < 1 || curPageNum > totalPageCount);

  if (pageOutOfRange) {
    return (
      <div
        className="reader-container-nhentai"
        style={{
          alignItems: "center",
          justifyContent: "center",
          flexDirection: "column",
          gap: "16px",
          color: "white",
        }}
      >
        <h2>Page {pageNumber} does not exist in this chapter.</h2>
        <p>
          This chapter has {totalPageCount} page
          {totalPageCount !== 1 ? "s" : ""}. Redirecting...
        </p>
      </div>
    );
  }

  if (!selectedPage) {
    return (
      <div
        className="reader-container-nhentai"
        style={{ alignItems: "center", justifyContent: "center" }}
      >
        <CircularProgress size={12} />
        <p>Loading page...</p>
      </div>
    );
  }

  // Show debug's box colour for an item: selected, then its QA state, then approved. The OCR
  // pieces (#243) are drawn in their region's colour.
  const debugBoxColour = (item: (typeof renderItems)[number]) => {
    const isSelected = selectedItem?.id === item.id;
    const qaStatus = item.regions.find((r) => r.qaStatus === "failed")
      ? "failed"
      : item.regions.find(
            (r) =>
              r.qaStatus === "cleanup_review" || r.qaStatus === "manual_review",
          )
        ? "review"
        : item.regions.find((r) => r.qaStatus === "direct_fix")
          ? "direct_fix"
          : item.regions.find((r) => r.qaStatus === "passed")
            ? "passed"
            : null;
    const stroke = isSelected
      ? item.isConversation
        ? "var(--conversation)"
        : "var(--primary)"
      : qaStatus === "failed"
        ? "#ef4444"
        : qaStatus === "review"
          ? "var(--warning)"
          : qaStatus === "direct_fix"
            ? "#f59e0b"
            : item.approved
              ? item.isConversation
                ? "var(--conversation)"
                : "var(--primary)"
              : item.isConversation
                ? "var(--conversation)"
                : "var(--success)";
    return { qaStatus, stroke };
  };

  return (
    <div className="reader-container-nhentai">
      <ReaderTopNav
        title={`${selectedSeries ? selectedSeries.title : "Series"} \u2014 Chapter ${selectedChapter?.chapterNumber} \u2014 Page ${selectedPage?.pageNumber}`}
        segments={navSegments}
        onBack={chromeHandlers.onBack}
        onToggleLeftSidebar={chromeHandlers.onToggleLeftSidebar}
        onToggleRightSidebar={chromeHandlers.onToggleRightSidebar}
        leftSidebarOpen={showLeftSidebar}
        rightSidebarOpen={showRightSidebar}
        reviewCount={issues.length}
        onReviewClick={chromeHandlers.onReviewClick}
      />

      {/* Main Workspace split */}
      <div className="reader-workspace-frame-nhentai">
        {/* Left Sidebar (Global Controls) */}
        {showLeftSidebar && (
          <ReaderLeftSidebar
            showPanels={showPanels}
            setShowPanels={setShowPanels}
            showOcr={showOcr}
            setShowOcr={setShowOcr}
            showOcrFragments={showOcrFragments}
            setShowOcrFragments={setShowOcrFragments}
            cleanScanlationView={cleanScanlationView}
            setCleanScanlationView={setCleanScanlationView}
            setManuallyShownOcrLayers={setManuallyShownOcrLayers}
            groupByConversation={groupByConversation}
            setGroupByConversation={setGroupByConversation}
            zoom={zoom}
            setZoom={setZoom}
            fitMode={fitMode}
            prefetchAhead={prefetchAhead}
            setPrefetchAhead={setPrefetchAhead}
            setFitMode={setFitMode}
            curPageNum={selectedPage?.pageNumber || 0}
            totalPages={totalPageCount}
            navigateToPage={navigateToPage}
            prevChapter={prevChapter}
            nextChapter={nextChapter}
            navigateToChapter={chromeHandlers.navigateToChapter}
            selectedPage={selectedPage}
            handleDeletePage={handleDeletePage}
            handleChangePageNumber={handleChangePageNumber}
          />
        )}

        {/* Center Canvas */}
        <div
          className="reader-main-nhentai"
          style={{
            position: "relative",
            backgroundColor: "var(--bg-canvas)",
            backgroundImage:
              "radial-gradient(ellipse at center, rgba(0,0,0,0.03) 0%, rgba(0,0,0,0.07) 100%)",
          }}
        >
          {isLoadingPageDetails && (
            <div
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                height: "100%",
                zIndex: 1000,
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                justifyContent: "center",
                background: "rgba(20,20,22,0.55)",
                backdropFilter: "blur(2px)",
                color: "white",
                gap: "8px",
              }}
            >
              <CircularProgress
                size={22}
                sx={{ color: "white" }}
              />
              <div style={{ fontSize: "13px", fontWeight: 500 }}>
                Loading page details...
              </div>
            </div>
          )}
          <div
            ref={canvasAreaRef}
            className="reader-canvas-area"
            onMouseDown={handleMouseDownCanvas}
            onMouseMove={handleMouseMoveCanvas}
            onMouseUp={handleMouseUpCanvas}
            onMouseLeave={handleMouseUpCanvas}
            onTouchStart={handleTouchStart}
            onTouchMove={handleTouchMove}
            onTouchEnd={handleTouchEnd}
            onClick={handleCanvasAreaClick}
            style={{
              overflow: "hidden",
              cursor: isDraggingCanvas ? "grabbing" : "grab",
              touchAction: isTouchScreen ? "none" : "auto",
              padding: "32px",
              boxSizing: "border-box",
            }}
          >
            <div
              ref={canvasWrapperRef}
              className="manga-canvas-wrapper"
              style={{
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
                transformOrigin: "center center",
                position: "relative",
                transition: isDraggingCanvas
                  ? "none"
                  : "transform 0.15s ease-out",
                userSelect: "none",
                boxShadow:
                  "0 1px 3px rgba(0,0,0,0.12), 0 12px 32px rgba(0,0,0,0.18)",
              }}
            >
              <img
                ref={imgRef}
                src={pageImageSrc ?? undefined}
                alt={`Page ${selectedPage.pageNumber}`}
                className="reader-image"
                onLoad={(e) => {
                  setIsImageLoaded(true);
                  handleImgLoad(e);
                }}
                onError={() => setPageImageError(true)}
                style={{
                  width: fitMode === "width" ? "100%" : "auto",
                  height: fitMode === "height" ? "85vh" : "auto",
                  maxHeight: fitMode === "page" ? "80vh" : "none",
                  maxWidth: fitMode === "page" ? "100%" : "none",
                  display: "block",
                }}
                draggable={false}
              />
              {pageImageError && (
                <div
                  style={{
                    position: "absolute",
                    inset: 0,
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "center",
                    background: "rgba(20,20,22,0.75)",
                    color: "white",
                    fontSize: "13px",
                    fontWeight: 500,
                    textAlign: "center",
                    padding: "16px",
                    zIndex: 2,
                  }}
                >
                  Could not load this page image. Check your connection, then
                  reload.
                </div>
              )}
              <svg
                className="svg-overlay"
                viewBox={`0 0 ${imageDims.w} ${imageDims.h}`}
                style={{
                  pointerEvents: "auto",
                  // Gated on the image itself, not just on page details. Details can arrive
                  // before the bytes do, which used to paint annotations over a blank page;
                  // this also still hides stale overlays while new page data loads.
                  visibility:
                    isLoadingPageDetails || !isImageLoaded || !patchesSettled
                      ? "hidden"
                      : "visible",
                }}
              >
                {/* Tracker R7: source → cleanup → text, as ContentScene paints the export. */}
                <g data-scene-layer="cleanup">
                  {patches.map((patch) =>
                    patchUrls[patch.patchSha256] ? (
                      <image
                        key={patch.element.id}
                        data-cleanup-id={`cleanup-${patch.element.id}`}
                        href={patchUrls[patch.patchSha256]}
                        x={patch.x}
                        y={patch.y}
                        width={patch.width}
                        height={patch.height}
                        preserveAspectRatio={CLEANUP_PRESERVE_ASPECT_RATIO}
                        opacity={patch.opacity}
                        onClick={(e) => {
                          if (cleanScanlationView) return;
                          e.stopPropagation();
                          setSelectedItem({
                            ...patch.element,
                            isLayerElement: true,
                          });
                          setActiveLayerId(patch.element.layerId);
                        }}
                        style={{
                          cursor: cleanScanlationView ? "default" : "pointer",
                        }}
                      />
                    ) : null,
                  )}
                </g>

                {inpaintingView && (
                  <g
                    data-scene-layer="mask-tints"
                    pointerEvents="none"
                  >
                    <defs>
                      <filter id="inpainting-mask-tint">
                        {/* White mask -> translucent amber, so the patches read at a glance. */}
                        <feColorMatrix
                          type="matrix"
                          values="0 0 0 0 1  0 0 0 0 0.6  0 0 0 0 0  0 0 0 0.35 0"
                        />
                      </filter>
                    </defs>
                    {patches.map((patch) => {
                      const mask = patch.element.cleanupRef?.maskSha256;
                      return mask && maskUrls[mask] ? (
                        <image
                          key={`tint-${patch.element.id}`}
                          data-mask-tint={patch.element.id}
                          href={maskUrls[mask]}
                          x={patch.x}
                          y={patch.y}
                          width={patch.width}
                          height={patch.height}
                          preserveAspectRatio={CLEANUP_PRESERVE_ASPECT_RATIO}
                          filter="url(#inpainting-mask-tint)"
                        />
                      ) : null;
                    })}
                    {patches
                      .filter(
                        (patch) => patch.element.id === highlightedPatchId,
                      )
                      .map((patch) => (
                        <rect
                          key={`highlight-${patch.element.id}`}
                          data-patch-highlight={patch.element.id}
                          x={patch.x}
                          y={patch.y}
                          width={patch.width}
                          height={patch.height}
                          fill="rgba(33,150,243,0.12)"
                          stroke="var(--primary, #2196f3)"
                          strokeWidth={3 * screenPx}
                          strokeDasharray={`${8 * screenPx} ${5 * screenPx}`}
                        />
                      ))}
                  </g>
                )}

                {showPanels &&
                  !inpaintingView &&
                  !cleanScanlationView &&
                  panels.map((p) => (
                    <rect
                      key={p.id}
                      x={p.bboxX}
                      y={p.bboxY}
                      width={p.bboxW}
                      height={p.bboxH}
                      className="svg-panel-box"
                      style={{ pointerEvents: "none" }}
                    />
                  ))}

                {showOcr &&
                  !cleanScanlationView &&
                  !inpaintingView &&
                  renderItems.map((item) => {
                    const isSelected = selectedItem?.id === item.id;
                    const isApproved = item.approved;
                    const { qaStatus, stroke } = debugBoxColour(item);
                    return (
                      <g
                        key={item.id}
                        onClick={() => {
                          setSelectedItem(item);
                          setActiveRegion(item.regions[0] || null);
                        }}
                        onMouseEnter={() => handleMouseEnterItem(item)}
                        style={{
                          cursor: "pointer",
                          pointerEvents:
                            interactionMode !== "none" ? "none" : "auto",
                        }}
                      >
                        <rect
                          x={item.bboxX}
                          y={item.bboxY}
                          width={item.bboxW}
                          height={item.bboxH}
                          className={
                            item.isConversation ? "svg-conv-box" : "svg-ocr-box"
                          }
                          style={{
                            fill: isSelected
                              ? item.isConversation
                                ? "var(--conversation-glow-selected)"
                                : "var(--primary-glow-selected)"
                              : isApproved
                                ? item.isConversation
                                  ? "var(--conversation-glow-approved)"
                                  : "var(--primary-glow-approved)"
                                : item.isConversation
                                  ? "var(--conversation-glow)"
                                  : "var(--success-glow)",
                            stroke,
                            strokeWidth:
                              isSelected || isApproved
                                ? 2.5
                                : qaStatus === "failed" || qaStatus === "review"
                                  ? 2.5
                                  : 1.5,
                            strokeDasharray:
                              !isSelected &&
                              (qaStatus === "failed" || qaStatus === "review")
                                ? "4 2"
                                : undefined,
                          }}
                        />
                        <g
                          transform={`translate(${item.bboxX + 10}, ${item.bboxY + 10})`}
                        >
                          <circle
                            cx="0"
                            cy="0"
                            r="8"
                            fill={
                              isSelected
                                ? item.isConversation
                                  ? "var(--conversation)"
                                  : "var(--primary)"
                                : qaStatus === "failed"
                                  ? "#ef4444"
                                  : qaStatus === "review"
                                    ? "var(--warning)"
                                    : qaStatus === "direct_fix"
                                      ? "#f59e0b"
                                      : isApproved
                                        ? item.isConversation
                                          ? "var(--conversation)"
                                          : "var(--primary)"
                                        : item.isConversation
                                          ? "var(--conversation)"
                                          : "var(--success)"
                            }
                          />
                          <text
                            x="0"
                            y="0"
                            className="bubble-text-tag"
                            style={{
                              textAnchor: "middle",
                              dominantBaseline: "central",
                              fontSize: "9px",
                              fontWeight: "bold",
                              fill: "#ffffff",
                            }}
                          >
                            {isApproved
                              ? "✓"
                              : item.regions[0]?.bubbleReadingOrder || 1}
                          </text>
                        </g>
                      </g>
                    );
                  })}

                {/* Review regions with "Show debug" off: no mark on the page (user decision,
                    2026-09-30), but a click on one still opens it, and the one open in the
                    inspector is outlined. Under the text layers, so clicking English still
                    selects the element. */}
                {!showOcr && !cleanScanlationView && !inpaintingView && (
                  <g data-testid="review-hit-areas">
                    {issues.map(({ region }) => (
                      <rect
                        key={`review-hit-${region.id}`}
                        data-review-region={region.id}
                        x={region.bboxX}
                        y={region.bboxY}
                        width={region.bboxW}
                        height={region.bboxH}
                        fill="transparent"
                        style={{
                          cursor: "pointer",
                          pointerEvents:
                            interactionMode !== "none" ? "none" : "all",
                        }}
                        onClick={() => selectRegionForReview(region)}
                      />
                    ))}
                    {selectedRegionId &&
                      (() => {
                        const region = allRegionsById.get(selectedRegionId);
                        return region ? (
                          <rect
                            data-review-selected={region.id}
                            x={region.bboxX}
                            y={region.bboxY}
                            width={region.bboxW}
                            height={region.bboxH}
                            className="svg-ocr-box"
                            style={{
                              fill: "var(--primary-glow-selected)",
                              stroke: "var(--primary)",
                              strokeWidth: 2.5,
                              pointerEvents: "none",
                            }}
                          />
                        ) : null;
                      })()}
                  </g>
                )}

                {sortedLayers.map((lData) => {
                  const hasTranslation = layers.some(
                    (ld) => ld.layer.type === "translation",
                  );
                  const isOcrHidden =
                    cleanScanlationView &&
                    hasTranslation &&
                    lData.layer.type === "ocr" &&
                    !manuallyShownOcrLayers.has(lData.layer.id);
                  // Inpainting layers are painted above, under every text layer.
                  if (
                    inpaintingView ||
                    !isLayerShown(lData.layer, layers) ||
                    isOcrHidden ||
                    isInpaintingLayer(lData.layer)
                  )
                    return null;
                  return lData.elements.map((element) => {
                    if (!element.visible) return null;
                    if (
                      lData.layer.type !== "ocr" &&
                      isUnpatchedSoundEffect(
                        element,
                        element.regionId
                          ? allRegionsById.get(element.regionId)
                          : null,
                      )
                    )
                      return null;

                    const isSelected =
                      selectedItem?.id === element.id &&
                      selectedItem?.isLayerElement;

                    const relatedRegion = element.regionId
                      ? filteredOcrRegions.find(
                          (r) => r.id === element.regionId,
                        )
                      : null;
                    const elQaStatus = relatedRegion
                      ? relatedRegion.qaStatus
                      : null;

                    // Run text fitting. AUDIT-R1: the fit box is the element's box minus the
                    // same inset every export uses; `elementFit` is shared with the issues list.
                    const {
                      box: svgFitBox,
                      fit,
                      fontSize,
                      overflow,
                    } = elementFit(element, textBoxGeometry);
                    // The preview's DOM box must be the rectangle the fitter was given, not a
                    // literal. `svgFitBox.x` is `element.x` plus the configured, clamped padding,
                    // so this is that padding after every guard textFitBox applies.
                    const previewPadding = svgFitBox.x - element.x;
                    const textToRender = fit.lines.join("\n");
                    // The export's halo (ContentScene): a stroke in the element's background colour,
                    // drawn for every line before any fill, so no line's halo covers its neighbour.
                    const outlineColour = element.backgroundColor?.trim();
                    const textPasses: ("stroke" | "fill")[] = outlineColour
                      ? ["stroke", "fill"]
                      : ["fill"];
                    const textPassStyle = (
                      pass: "stroke" | "fill",
                    ): React.CSSProperties =>
                      pass === "fill"
                        ? { color: element.textColor || "#000000" }
                        : {
                            color: "transparent",
                            WebkitTextStroke: `${Math.max(1, fontSize * STROKE_WIDTH_RATIO)}px ${outlineColour}`,
                          };

                    const width = element.maxWidth || 100;
                    const height = element.maxHeight || 100;
                    const cx = element.x + width / 2;
                    const cy = element.y + height / 2;

                    // Support masking toggle via wordWrap field. No region's text gets the
                    // flat plate any more (user review, 2026-10-02: it was the "old type mask"):
                    // a patch cleans under it, or the source shows. Region-less text is never
                    // plated either: the export draws it as manual text over the page. Only an
                    // "Add Mask" element (no region, no text) keeps its editor-only plate.
                    const hasText = Boolean((element.text || "").trim());
                    const isMaskEnabled =
                      (cleanScanlationView || element.wordWrap) &&
                      !element.regionId &&
                      !hasText;

                    return (
                      <g
                        key={element.id}
                        data-element-id={element.id}
                        // AUDIT-R5. Everything in this group except the mask polygon is expressed
                        // in the element's own unrotated box coordinates — the backdrop rect, the
                        // editor borders, the drag handle and the text — so the group turns as a
                        // whole. The polygon is the one exception: it is already in absolute page
                        // coordinates and carries the rotation itself, so it undoes this rotation
                        // about the same centre and nets out to identity.
                        //
                        // The old guard skipped the rotation entirely whenever a polygon existed,
                        // which is precisely when the user had rotated something — the rotation
                        // handle only appears in reshape mode, and reshape mode requires a
                        // polygon. So the plate turned and the text stayed level.
                        transform={`rotate(${element.rotation || 0}, ${cx}, ${cy})`}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelectedItem({ ...element, isLayerElement: true });
                          setActiveLayerId(element.layerId);
                        }}
                        style={{ cursor: "pointer" }}
                      >
                        {/* Backdrop Mask */}
                        {isMaskEnabled &&
                          (element.maskPolygon ? (
                            (() => {
                              try {
                                const pts = JSON.parse(element.maskPolygon);
                                if (Array.isArray(pts) && pts.length > 0) {
                                  const pointsStr = pts
                                    .map((p) => `${p[0]},${p[1]}`)
                                    .join(" ");
                                  return (
                                    <>
                                      <polygon
                                        points={pointsStr}
                                        transform={`rotate(${-(element.rotation || 0)}, ${cx}, ${cy})`}
                                        fill={
                                          element.backgroundColor || "#ffffff"
                                        }
                                        stroke="none"
                                      />
                                      {/* Tracker R2: the polygon is the whole plate. The box
                                          fill that used to follow it for free-standing text was
                                          the flat slab on the artwork. Same rule as
                                          paintLayerMask. */}
                                    </>
                                  );
                                }
                              } catch {
                                // Ignore parsing errors
                              }
                              return null;
                            })()
                          ) : element.regionId ? null : element.boxShape === // R2: pipeline free text without a polygon gets no plate
                            "elliptical" ? (
                            <ellipse
                              cx={cx}
                              cy={cy}
                              rx={width / 2}
                              ry={height / 2}
                              fill={element.backgroundColor || "#ffffff"}
                              stroke="none"
                            />
                          ) : (
                            <rect
                              x={element.x}
                              y={element.y}
                              width={width}
                              height={height}
                              fill={element.backgroundColor || "#ffffff"}
                              stroke="none"
                            />
                          ))}

                        {/* Developer/Editor borders */}
                        {!cleanScanlationView && (
                          <rect
                            x={element.x}
                            y={element.y}
                            width={width}
                            height={height}
                            fill="transparent"
                            stroke={
                              isSelected
                                ? "var(--primary)"
                                : elQaStatus === "failed" ||
                                    elQaStatus === "manual_review"
                                  ? "#ef4444"
                                  : elQaStatus === "direct_fix"
                                    ? "#f59e0b"
                                    : "rgba(139, 92, 246, 0.4)"
                            }
                            strokeWidth={
                              isSelected
                                ? 2
                                : elQaStatus === "failed" ||
                                    elQaStatus === "manual_review"
                                  ? 2
                                  : 1
                            }
                            strokeDasharray={
                              isSelected
                                ? "none"
                                : elQaStatus === "failed" ||
                                    elQaStatus === "manual_review"
                                  ? "none"
                                  : "4 4"
                            }
                          />
                        )}

                        {/* Interactive overlay rect for drag-to-position mode */}
                        {!cleanScanlationView && (
                          <rect
                            className="element-drag-handle"
                            x={element.x}
                            y={element.y}
                            width={width}
                            height={height}
                            fill="white"
                            fillOpacity={0}
                            style={{
                              cursor:
                                interactionMode === "drag" && isSelected
                                  ? "move"
                                  : "pointer",
                              pointerEvents: "auto",
                              touchAction: "none",
                            }}
                            onPointerDown={(e) => {
                              if (interactionMode === "drag" && isSelected) {
                                handleElementDragStart(e, element);
                              }
                            }}
                          />
                        )}

                        {/* Warning/Overflow border in editor mode */}
                        {overflow && !cleanScanlationView && (
                          <rect
                            x={element.x - 2}
                            y={element.y - 2}
                            width={width + 4}
                            height={height + 4}
                            fill="white"
                            fillOpacity={0}
                            stroke="#ef4444"
                            strokeWidth="1.5"
                            strokeDasharray="2 2"
                            style={{ pointerEvents: "none" }}
                          />
                        )}

                        {/* Vertex + Rotation Handles (Reshape Mode) */}
                        {isSelected &&
                          interactionMode === "reshape" &&
                          !cleanScanlationView &&
                          (() => {
                            const currentPolygon: Polygon | null = (() => {
                              if (!element.maskPolygon) return null;
                              try {
                                return JSON.parse(
                                  element.maskPolygon,
                                ) as Polygon;
                              } catch {
                                return null;
                              }
                            })();
                            if (!currentPolygon || currentPolygon.length < 3)
                              return null;

                            const centroid = polygonCentroid(currentPolygon);
                            const bbox = polygonBBox(currentPolygon);
                            // Rotation handle sits 32px above the bbox top, at centroid X
                            const rotHandleX = centroid[0];
                            const rotHandleY = Math.max(10, bbox.y - 32);
                            const vertexRadius = isTouchScreen ? 10 : 7;

                            return (
                              // #179 (AUDIT-R13): the outline and these controls are page-space points, but they sit
                              // inside the element's rotated group. Undo that turn here, as the backdrop polygon does, or
                              // they are drawn at twice the angle and drags start from the wrong places.
                              <g
                                className="reshape-controls"
                                transform={`rotate(${-(element.rotation || 0)}, ${cx}, ${cy})`}
                              >
                                {/* Dashed polygon outline */}
                                <polygon
                                  points={currentPolygon
                                    .map((p) => `${p[0]},${p[1]}`)
                                    .join(" ")}
                                  fill="none"
                                  stroke="var(--primary)"
                                  strokeWidth={2}
                                  strokeDasharray="6 3"
                                  style={{ pointerEvents: "none" }}
                                />

                                {/* Vertex handles */}
                                {currentPolygon.map(([px, py], vi) => (
                                  <circle
                                    key={`vtx-${vi}`}
                                    className="reshape-vertex-handle"
                                    cx={px}
                                    cy={py}
                                    r={vertexRadius}
                                    fill="var(--primary)"
                                    stroke="#ffffff"
                                    strokeWidth={2}
                                    style={{
                                      cursor: "grab",
                                      pointerEvents: "auto",
                                      touchAction: "none",
                                    }}
                                    onPointerDown={(e) =>
                                      handleVertexDragStart(
                                        e,
                                        element,
                                        vi,
                                        currentPolygon,
                                      )
                                    }
                                  />
                                ))}

                                {/* Stem line to rotation handle */}
                                <line
                                  x1={centroid[0]}
                                  y1={bbox.y}
                                  x2={rotHandleX}
                                  y2={rotHandleY}
                                  stroke="var(--primary)"
                                  strokeWidth={1.5}
                                  strokeDasharray="3 2"
                                  style={{ pointerEvents: "none" }}
                                />

                                {/* Rotation handle circle */}
                                <circle
                                  className="reshape-rotation-handle"
                                  cx={rotHandleX}
                                  cy={rotHandleY}
                                  r={isTouchScreen ? 12 : 9}
                                  fill="var(--primary)"
                                  stroke="#ffffff"
                                  strokeWidth={2}
                                  style={{
                                    cursor: "grab",
                                    pointerEvents: "auto",
                                    touchAction: "none",
                                  }}
                                  onPointerDown={(e) =>
                                    handleRotationDragStart(
                                      e,
                                      element,
                                      currentPolygon,
                                    )
                                  }
                                />
                                {/* Rotation icon (arc arrow) */}
                                <path
                                  d={`M${rotHandleX - 4},${rotHandleY - 1} A4,4 0 1,1 ${rotHandleX + 4},${rotHandleY - 1}`}
                                  fill="none"
                                  stroke="#ffffff"
                                  strokeWidth={1.5}
                                  strokeLinecap="round"
                                  style={{ pointerEvents: "none" }}
                                />
                                <path
                                  d={`M${rotHandleX + 2},${rotHandleY - 3} L${rotHandleX + 5},${rotHandleY - 1}`}
                                  fill="none"
                                  stroke="#ffffff"
                                  strokeWidth={1.5}
                                  strokeLinecap="round"
                                  style={{ pointerEvents: "none" }}
                                />
                              </g>
                            );
                          })()}

                        <foreignObject
                          x={element.x}
                          y={element.y}
                          width={width}
                          height={height}
                          style={{ pointerEvents: "none" }}
                        >
                          <div
                            style={{
                              width: "100%",
                              height: "100%",
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "center",
                              textAlign: "center",
                              padding: `${previewPadding}px`,
                              boxSizing: "border-box",
                              overflow: "hidden",
                            }}
                          >
                            {element.maskPolygon ? (
                              <div
                                style={{
                                  position: "relative",
                                  width: "100%",
                                  height: "100%",
                                }}
                              >
                                {textPasses.flatMap((pass) =>
                                  fit.lines.map((line, i) => {
                                    const lineCenterX =
                                      fit.lineCenters &&
                                      fit.lineCenters.at(i) !== undefined
                                        ? (fit.lineCenters.at(i) ??
                                          element.x + width / 2)
                                        : element.x + width / 2;
                                    const lineH = fontSize * 1.2;
                                    const startY =
                                      element.y +
                                      height / 2 -
                                      ((fit.lines.length - 1) * lineH) / 2;
                                    const lineY = startY + i * lineH;

                                    return (
                                      <div
                                        key={`${pass}-${i}`}
                                        data-text-pass={pass}
                                        style={{
                                          position: "absolute",
                                          left: `${lineCenterX - element.x - previewPadding}px`,
                                          top: `${lineY - element.y - previewPadding}px`,
                                          transform: "translate(-50%, -50%)",
                                          fontFamily: fontFamilyList(
                                            element.font || "Comic Neue",
                                          ),
                                          fontSize: `${fontSize}px`,
                                          fontWeight:
                                            element.fontWeight || "normal",
                                          fontStyle:
                                            element.fontStyle || "normal",
                                          lineHeight: "1.2",
                                          whiteSpace: "nowrap",
                                          ...textPassStyle(pass),
                                        }}
                                      >
                                        {line}
                                      </div>
                                    );
                                  }),
                                )}
                              </div>
                            ) : (
                              <div
                                style={{
                                  display: "grid",
                                  width: "100%",
                                }}
                              >
                                {textPasses.map((pass) => (
                                  <div
                                    key={pass}
                                    data-text-pass={pass}
                                    style={{
                                      gridArea: "1 / 1",
                                      fontFamily: fontFamilyList(
                                        element.font || "Comic Neue",
                                      ),
                                      fontSize: `${fontSize}px`,
                                      fontWeight:
                                        element.fontWeight || "normal",
                                      fontStyle: element.fontStyle || "normal",
                                      lineHeight: "1.2",
                                      whiteSpace: "pre-wrap",
                                      wordBreak: "break-word",
                                      textAlign: "center",
                                      width: "100%",
                                      ...textPassStyle(pass),
                                    }}
                                  >
                                    {textToRender}
                                  </div>
                                ))}
                              </div>
                            )}
                          </div>
                        </foreignObject>
                      </g>
                    );
                  });
                })}

                {/* #243: each region's OCR pieces, above the text layers so a piece under English
                    can still be hovered. The dashed outline takes no pointer; a wide transparent
                    band along it carries the hover label and the click, so the inside of a piece
                    (usually under a text box) still reaches the text element. */}
                {showOcr &&
                  showOcrFragments &&
                  !cleanScanlationView &&
                  !inpaintingView && (
                    <g data-testid="ocr-fragments">
                      {renderItems.flatMap((item) => {
                        return item.regions.flatMap((region) => {
                          // Coloured by the piece's own region (its QA state, and whether it
                          // is the one selected), even inside a conversation box.
                          const { stroke } = debugBoxColour({
                            ...item,
                            id: `region-${region.id}`,
                            regions: [region],
                            approved: region.approved === true,
                          });
                          const fragments = ocrFragmentsOf(region);
                          return fragments.map((fragment, position) => {
                            const points = fragment.quad
                              .map(([x, y]) => `${x},${y}`)
                              .join(" ");
                            return (
                              <g
                                key={`${region.id}-fragment-${fragment.index}`}
                                // The piece's own region, even when its box is a whole
                                // conversation.
                                onClick={() => selectRegionForReview(region)}
                              >
                                <polygon
                                  points={points}
                                  style={{
                                    fill: "none",
                                    stroke,
                                    strokeWidth: 1,
                                    strokeDasharray: "3 2",
                                    vectorEffect: "non-scaling-stroke",
                                    pointerEvents: "none",
                                  }}
                                />
                                <polygon
                                  data-ocr-fragment={region.id}
                                  points={points}
                                  style={{
                                    fill: "none",
                                    stroke: "transparent",
                                    strokeWidth: 8,
                                    vectorEffect: "non-scaling-stroke",
                                    cursor: "pointer",
                                    pointerEvents:
                                      interactionMode !== "none"
                                        ? "none"
                                        : "stroke",
                                  }}
                                >
                                  <title>
                                    {ocrFragmentLabel(
                                      fragment,
                                      position,
                                      fragments.length,
                                    )}
                                  </title>
                                </polygon>
                              </g>
                            );
                          });
                        });
                      })}
                    </g>
                  )}

                {/* Issues are shown by the debug boxes (Show debug colours a flagged region) and by
                    the Issues list in the sidebar. The amber outlines that used to mark them with
                    the boxes off were removed on 2026-09-30: with debug off the page is for
                    reading, and Clean Scanlation drew them over the finished page. */}

                {/* Merge mode: the path the picked pieces will be read along. */}
                {mergeMode && mergePreview && mergePreview.order.length > 1 && (
                  <polyline
                    points={mergePreview.order
                      .map((id) => ocrRegions.find((r) => r.id === id))
                      .filter((r): r is OcrRegion => !!r)
                      .map(
                        (r) =>
                          `${r.bboxX + r.bboxW / 2},${r.bboxY + r.bboxH / 2}`,
                      )
                      .join(" ")}
                    style={{
                      fill: "none",
                      stroke: "var(--primary)",
                      strokeWidth: 2,
                      strokeDasharray: "2 3",
                      strokeLinejoin: "round",
                      vectorEffect: "non-scaling-stroke",
                      pointerEvents: "none",
                    }}
                  />
                )}
                {/* Merge mode: every region is a target; picked ones fill in and are numbered in
                    the order the merge will read them. */}
                {mergeMode &&
                  ocrRegions.map((r) => {
                    const picked = mergeSelection.includes(r.id);
                    const position = mergePosition.get(r.id);
                    return (
                      <g
                        key={`merge-${r.id}`}
                        onClick={() => handleToggleMergeRegion(r.id)}
                        style={{ cursor: "pointer", pointerEvents: "auto" }}
                      >
                        <title>
                          {picked
                            ? "Remove from the block"
                            : "Add to the block"}
                        </title>
                        <rect
                          x={r.bboxX}
                          y={r.bboxY}
                          width={r.bboxW}
                          height={r.bboxH}
                          rx={4 * screenPx}
                          style={{
                            fill: picked
                              ? "color-mix(in srgb, var(--primary) 28%, transparent)"
                              : "color-mix(in srgb, var(--primary) 6%, transparent)",
                            stroke: "var(--primary)",
                            strokeWidth: picked ? 3 : 1.5,
                            strokeDasharray: picked ? undefined : "5 4",
                            vectorEffect: "non-scaling-stroke",
                          }}
                        />
                        <circle
                          cx={r.bboxX}
                          cy={r.bboxY}
                          r={11 * screenPx}
                          fill={picked ? "var(--primary)" : "#ffffff"}
                          stroke="var(--primary)"
                          strokeWidth={1.5}
                          style={{ vectorEffect: "non-scaling-stroke" }}
                        />
                        <text
                          x={r.bboxX}
                          y={r.bboxY}
                          style={{
                            textAnchor: "middle",
                            dominantBaseline: "central",
                            fontSize: `${12 * screenPx}px`,
                            fontWeight: 700,
                            fill: picked ? "#ffffff" : "var(--primary)",
                            pointerEvents: "none",
                          }}
                        >
                          {picked
                            ? (position ?? "…")
                            : r.bubbleReadingOrder || "?"}
                        </text>
                      </g>
                    );
                  })}

                {/* Tracker R7: the selected patch's frame and handles, above the text so a patch
                    under a text box can still be moved and resized. Editor chrome only. */}
                {selectedPatch &&
                  !cleanScanlationView &&
                  selectedPatch.visible === true && (
                    <g data-editor-handle="inpainting">
                      <rect
                        x={selectedPatch.x}
                        y={selectedPatch.y}
                        width={selectedPatch.maxWidth || 1}
                        height={selectedPatch.maxHeight || 1}
                        fill="white"
                        fillOpacity={0}
                        stroke="var(--primary)"
                        strokeWidth={2 * screenPx}
                        strokeDasharray={`${6 * screenPx} ${3 * screenPx}`}
                        style={{
                          cursor: "move",
                          pointerEvents: "auto",
                          touchAction: "none",
                        }}
                        onPointerDown={(e) =>
                          handleElementDragStart(e, selectedPatch, "move")
                        }
                      />
                      <rect
                        aria-label="Resize patch"
                        x={
                          selectedPatch.x +
                          (selectedPatch.maxWidth || 1) -
                          6 * screenPx
                        }
                        y={
                          selectedPatch.y +
                          (selectedPatch.maxHeight || 1) -
                          6 * screenPx
                        }
                        width={12 * screenPx}
                        height={12 * screenPx}
                        fill="var(--primary)"
                        stroke="#ffffff"
                        strokeWidth={1.5 * screenPx}
                        style={{
                          cursor: "nwse-resize",
                          pointerEvents: "auto",
                          touchAction: "none",
                        }}
                        onPointerDown={(e) =>
                          handleElementDragStart(e, selectedPatch, "resize")
                        }
                      />
                    </g>
                  )}
              </svg>
              {inpaintingView &&
                selectedPage &&
                isImageLoaded &&
                imageDims.w > 0 &&
                imageDims.h > 0 && (
                  <>
                    <div
                      ref={setInpaintingCanvasHost}
                      style={{ position: "absolute", inset: 0, zIndex: 3 }}
                    />
                    <InpaintingSession
                      key={selectedPage.id}
                      pageId={selectedPage.id}
                      token={user.token}
                      width={imageDims.w}
                      height={imageDims.h}
                      canvasHost={inpaintingCanvasHost}
                      panelHost={inpaintingPanelHost}
                      patches={patchListItems}
                      highlightedPatchId={highlightedPatchId}
                      onHighlightPatch={setHighlightedPatchId}
                      onDone={() => setInpaintingPageId(null)}
                      onQueued={(what) =>
                        showToast(
                          what === "restore"
                            ? "Restore queued — the original comes back when it lands"
                            : what === "both"
                              ? "Repaint and restore queued — they appear when they land"
                              : "Repaint queued — the new patch appears when it lands",
                          "info",
                        )
                      }
                      onError={(message) =>
                        showToast(`Repaint failed: ${message}`, "error")
                      }
                    />
                  </>
                )}
            </div>
          </div>
        </div>

        {/* Right Sidebar (Property Inspector); the mask editor's panel takes its place and
            follows the same toggle (user review, 2026-10-02). The navbar toggle that hides it
            brings it back, with Apply and Done; marks drawn meanwhile are kept. */}
        {inpaintingView && showRightSidebar && (
          <div
            ref={setInpaintingPanelHost}
            data-testid="inpainting-panel-host"
            style={{ display: "contents" }}
          />
        )}
        {showRightSidebar && !inpaintingView && (
          <ReaderRightSidebar
            {...rightSidebarHandlers}
            useFallbackModels={
              selectedChapter?.resolvedUseFallbackModels !== false
            }
            refusalModels={selectedChapter?.resolvedTlRefusalFallbackModels}
            primaryTlModel={selectedChapter?.resolvedTranslation?.model}
            pendingRedos={pendingRedos}
            layerHistory={layerHistory}
            reviewRows={reviewTally.rows}
            reviewHidden={!reviewable}
            selectedItem={selectedItem}
            setSelectedItem={setSelectedItem}
            activeLayerId={activeLayerId}
            setActiveLayerId={setActiveLayerId}
            sortedLayers={sortedLayers}
            layers={layers}
            manuallyShownOcrLayers={manuallyShownOcrLayers}
            cleanScanlationView={cleanScanlationView}
            isRedoingPageOcr={isRedoingPageOcr}
            isRedoingPageTranslation={isRedoingPageTranslation}
            interactionMode={interactionMode}
            freeShapeCorners={freeShapeCorners}
            setFreeShapeCorners={setFreeShapeCorners}
            setInteractionMode={setInteractionMode}
            undoStack={undoStack}
            dirtyElements={dirtyElements}
            ocrRegions={ocrRegions}
            isRedoingRegionOcr={isRedoingRegionOcr}
            issues={issues}
            isReviewingRegion={isReviewingRegion}
            mergeMode={mergeMode}
            mergeSelection={mergeSelection}
            mergePreview={mergePreview}
            isMerging={isMerging}
            isRedoingRegionTl={isRedoingRegionTl}
          />
        )}
      </div>

      {/* Confirm Modal */}
      <ConfirmModal
        isOpen={confirmModal.isOpen}
        title={confirmModal.title}
        message={confirmModal.message}
        confirmText={confirmModal.confirmText}
        isDangerous={confirmModal.isDangerous}
        onConfirm={confirmModal.onConfirm}
        onCancel={closeConfirm}
      />
      <InfoModal
        isOpen={infoModal.isOpen}
        title={infoModal.title}
        message={infoModal.message}
        type={infoModal.type}
        onClose={closeInfo}
      />
    </div>
  );
};

export default React.memo(Reader);
