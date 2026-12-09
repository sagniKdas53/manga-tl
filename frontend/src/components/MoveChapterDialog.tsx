import React, { useEffect, useMemo, useState } from "react";
import Alert from "@mui/material/Alert";
import Autocomplete from "@mui/material/Autocomplete";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import CircularProgress from "@mui/material/CircularProgress";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import type { Chapter, Series, User } from "../types";
import { isOneshot } from "../types";
import { safeFetch } from "../utils";

/**
 * Move a chapter to another series, or out to the library as a one-shot (#218).
 *
 * The server does the move in one transaction (`POST /api/series/chapters/{id}/move`, #226):
 * pages, layers and renders stay as they are and nothing re-renders. Here the user picks where
 * it goes and its number there; a number already taken is shown before confirming, and the
 * server's 409 (with the next free number) covers a series too long to check from here.
 *
 * With "keep settings" on, Move first asks the server for a dry run (#308). A setting the chapter
 * resolves to nothing today can't be kept if the new series sets one; the dialog names those and
 * the user can check them, then click Move anyway.
 */

export interface MoveChapterResult {
  chapter: Chapter;
  /** The series the chapter is in now. */
  series: Series;
  /** The one-shot the move emptied and deleted, if any. */
  removedSeriesId?: string | null;
  /** Settings `keepSettings` could not keep (API names). */
  unkeptSettings?: string[];
}

/** How the dialog names a setting the server could not keep. */
const SETTING_LABELS: Record<string, string> = {
  ocrProvider: "OCR provider",
  ocrModel: "OCR model",
  tlProvider: "translation provider",
  tlModel: "translation model",
  qaProvider: "QA provider",
  qaLlmModel: "QA LLM model",
  qaVlmModel: "QA VLM model",
  qaMode: "QA mode",
  routingStrategy: "routing strategy",
  cleanupMode: "cleanup mode",
};

interface MoveChapterDialogProps {
  open: boolean;
  onClose: () => void;
  user: User;
  chapter: Chapter;
  /** The series the chapter is in now. */
  series: Series;
  onMoved: (result: MoveChapterResult) => void;
}

/** At most this many pages of 100 series are listed. */
const MAX_SERIES_PAGES = 10;

/** The "Library (as a one-shot)" choice, listed with the series. */
const LIBRARY = "__library__";

type Destination = { id: string; label: string; series: Series | null };

const languagesOf = (s: Series) =>
  `${s.sourceLanguage || s.originalLanguage || "ja"} → ${s.targetLanguage || "en"}`;

/** The lowest whole number above every number taken (1 when none is). */
const nextFree = (taken: number[]) =>
  taken.length ? Math.floor(Math.max(...taken)) + 1 : 1;

export const MoveChapterDialog: React.FC<MoveChapterDialogProps> = ({
  open,
  onClose,
  user,
  chapter,
  series,
  onMoved,
}) => {
  const [options, setOptions] = useState<Series[]>([]);
  const [destination, setDestination] = useState<Destination | null>(null);
  const [taken, setTaken] = useState<number[] | null>(null);
  const [number, setNumber] = useState(chapter.chapterNumber);
  const [keepSettings, setKeepSettings] = useState(true);
  const [moving, setMoving] = useState(false);
  const [error, setError] = useState("");
  // What the dry run said keepSettings can't keep, and the exact request it was asked for.
  const [preview, setPreview] = useState<{
    key: string;
    names: string[];
  } | null>(null);

  const label = chapter.title || `Chapter ${chapter.chapterNumber}`;
  const fromOneshot = isOneshot(series);

  // Reset on open, and list the series a chapter can go into: not its own, and no one-shot
  // (a one-shot holds one chapter).
  useEffect(() => {
    if (!open) return;
    Promise.resolve().then(() => {
      setDestination(null);
      setTaken(null);
      setNumber(chapter.chapterNumber);
      setKeepSettings(true);
      setError("");
      setPreview(null);
    });
    // Every page (the server serves at most 100 a page), so the search covers the whole
    // library; capped so a huge library can't keep the dialog fetching.
    let cancelled = false;
    void (async () => {
      const all: Series[] = [];
      for (let page = 0; page < MAX_SERIES_PAGES; page++) {
        const res = await safeFetch(
          `/api/series?page=${page}&size=100&sortBy=updatedAt&sortDir=desc&kind=series`,
          { headers: { Authorization: `Bearer ${user.token}` } },
        ).catch(() => null);
        const data = res?.ok ? await res.json() : null;
        if (!data) break;
        all.push(...((data.content ?? []) as Series[]));
        if (page + 1 >= (data.totalPages ?? 1)) break;
      }
      if (!cancelled) setOptions(all.filter((s) => s.id !== series.id));
    })();
    return () => {
      cancelled = true;
    };
  }, [open, chapter.chapterNumber, series.id, user.token]);

  const destinations = useMemo<Destination[]>(
    () => [
      ...(fromOneshot
        ? []
        : [{ id: LIBRARY, label: "Library (as a one-shot)", series: null }]),
      ...options.map((s) => ({ id: s.id, label: s.title, series: s })),
    ],
    [options, fromOneshot],
  );

  const target = destination?.series ?? null;
  const toLibrary = destination?.id === LIBRARY;

  // The numbers taken in the chosen series; suggest the chapter's own number if it is free,
  // otherwise the next free one.
  useEffect(() => {
    if (!open || !target) return;
    let cancelled = false;
    safeFetch(`/api/series/${target.id}/chapters?page=0&size=100`, {
      headers: { Authorization: `Bearer ${user.token}` },
    })
      .then((r) => (r.ok ? r.json() : null))
      .then((d) => {
        if (cancelled) return;
        const numbers = ((d?.content ?? []) as Chapter[]).map(
          (c) => c.chapterNumber,
        );
        setTaken(numbers);
        setNumber(
          numbers.includes(chapter.chapterNumber)
            ? nextFree(numbers)
            : chapter.chapterNumber,
        );
      })
      .catch(() => !cancelled && setTaken([]));
    return () => {
      cancelled = true;
    };
  }, [open, target, chapter.chapterNumber, user.token]);

  const clash = Boolean(target && taken?.includes(number));
  const languagesDiffer = Boolean(
    target && languagesOf(target) !== languagesOf(series),
  );
  const canMove =
    !moving && (toLibrary || (Boolean(target) && number >= 0 && !clash));

  const moveRequest = toLibrary
    ? { oneshot: true, keepSettings }
    : { seriesId: target?.id, chapterNumber: number, keepSettings };
  const requestKey = JSON.stringify(moveRequest);
  // A warning stands only for the request it was asked for. A dry run that answers after the
  // user changed the destination, number or checkbox is ignored, so its warning can't show under
  // another choice, nor let "Move anyway" skip that choice's own dry run.
  const unkept = preview?.key === requestKey ? preview.names : null;

  const postMove = async (request: typeof moveRequest, dryRun: boolean) => {
    const res = await safeFetch(`/api/series/chapters/${chapter.id}/move`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${user.token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify(dryRun ? { ...request, dryRun: true } : request),
    });
    const body = await res.json().catch(() => null);
    if (!res.ok) {
      if (res.status === 409 && typeof body?.nextFreeNumber === "number") {
        setNumber(body.nextFreeNumber);
      }
      setError(body?.message || body?.detail || "The move failed.");
      return null;
    }
    return body;
  };

  const handleMove = async () => {
    if (!canMove) return;
    setMoving(true);
    setError("");
    // The request as it is now; whatever the user changes while this runs is a new request.
    const request = moveRequest;
    const key = requestKey;
    try {
      // Ask first, unless the user has already seen the warning for this choice.
      if (keepSettings && unkept === null) {
        const answer = await postMove(request, true);
        if (!answer) return;
        const names: string[] = Array.isArray(answer.unkeptSettings)
          ? answer.unkeptSettings
          : [];
        if (names.length > 0) {
          setPreview({ key, names });
          return;
        }
      }
      const body = await postMove(request, false);
      if (!body) return;
      onMoved(body as MoveChapterResult);
      onClose();
    } catch {
      setError("The move failed.");
    } finally {
      setMoving(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={moving ? undefined : onClose}
      maxWidth="sm"
      fullWidth
    >
      <DialogTitle>Move {label}</DialogTitle>
      <DialogContent dividers>
        <Typography
          variant="body2"
          sx={{ color: "text.secondary", mb: 2 }}
        >
          From {series.title}. Its pages, edits and renders move with it;
          nothing is translated again.
        </Typography>
        <Autocomplete
          options={destinations}
          value={destination}
          onChange={(_, value) => {
            setDestination(value);
            setTaken(null);
            setError("");
          }}
          getOptionLabel={(option) => option.label}
          isOptionEqualToValue={(a, b) => a.id === b.id}
          // Locked while a move or its dry run is out: the request sent is the one on screen.
          disabled={moving}
          renderInput={(params) => (
            <TextField
              {...params}
              label="Move to"
              placeholder="Search series"
            />
          )}
        />

        {target && (
          <TextField
            label="Chapter number"
            type="number"
            value={number}
            onChange={(e) => {
              setNumber(parseFloat(e.target.value) || 0);
            }}
            error={clash}
            disabled={moving}
            helperText={
              clash
                ? `${target.title} already has chapter ${number}. Next free: ${nextFree(taken ?? [])}.`
                : " "
            }
            fullWidth
            margin="normal"
          />
        )}
        {toLibrary && (
          <Typography
            variant="body2"
            sx={{ color: "text.secondary", mt: 2 }}
          >
            It becomes a one-shot titled{" "}
            <strong>
              {chapter.title ||
                `${series.title} — Chapter ${chapter.chapterNumber}`}
            </strong>
            , with {series.title}&apos;s languages and reading direction.
          </Typography>
        )}

        {languagesDiffer && target && (
          <Alert
            severity="warning"
            sx={{ mt: 1 }}
          >
            {target.title} translates {languagesOf(target)}; this chapter was
            translated {languagesOf(series)}. You can still move it.
          </Alert>
        )}

        <FormControlLabel
          sx={{ mt: 1 }}
          control={
            <Checkbox
              checked={keepSettings}
              disabled={moving}
              onChange={(e) => {
                setKeepSettings(e.target.checked);
              }}
            />
          }
          label="Keep this chapter's models and settings"
        />
        <Typography
          variant="body2"
          sx={{ color: "text.secondary" }}
        >
          {keepSettings
            ? "Anything it would otherwise pick up from the new series is set on the chapter."
            : "Anything not set on the chapter comes from the new series."}
        </Typography>

        {keepSettings && unkept && unkept.length > 0 && (
          <Alert
            severity="warning"
            sx={{ mt: 2 }}
          >
            {unkept.length === 1 ? "This setting" : "These settings"} can&apos;t
            be kept:{" "}
            {unkept.map((name) => SETTING_LABELS[name] ?? name).join(", ")}. The
            chapter has no value for {unkept.length === 1 ? "it" : "them"} now,
            and {target?.title ?? "the new series"} sets one, so the chapter
            will use {target?.title ?? "the new series"}&apos;s. Check{" "}
            {unkept.length === 1 ? "it" : "them"}, then click Move anyway.
          </Alert>
        )}

        {error && (
          <Alert
            severity="error"
            sx={{ mt: 2 }}
          >
            {error}
          </Alert>
        )}
      </DialogContent>
      <DialogActions>
        <Button
          onClick={onClose}
          disabled={moving}
        >
          Cancel
        </Button>
        <Button
          variant="contained"
          onClick={handleMove}
          disabled={!canMove}
          startIcon={
            moving ? (
              <CircularProgress
                size={16}
                color="inherit"
              />
            ) : null
          }
        >
          {moving ? "Moving…" : unkept?.length ? "Move anyway" : "Move"}
        </Button>
      </DialogActions>
    </Dialog>
  );
};

export default MoveChapterDialog;
