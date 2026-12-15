import React from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import CircularProgress from "@mui/material/CircularProgress";
import IconButton from "@mui/material/IconButton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import ClearIcon from "@mui/icons-material/Clear";
import type { ReviewPage } from "../hooks/useReviewPages";
import { readerPagePath } from "../utils/readerPath";
import {
  redoableRegions,
  reviewSummary,
  type ReviewRedo,
} from "../utils/reviewRows";

const REVIEW_COLOR = "#ff9800";

const pageLocation = (page: ReviewPage) => {
  const chapter =
    page.chapterNumber != null
      ? `Ch. ${page.chapterNumber}${page.chapterTitle ? ` · ${page.chapterTitle}` : ""}`
      : page.chapterTitle || "Chapter";
  return `${page.seriesTitle || "Untitled series"} · ${chapter}`;
};

/**
 * The notification drawer's "Needs review" list (#421; refusal plan §7): one row per page with
 * unresolved regions, from the server's current state, laid out like an activity notification.
 *
 * Read and Clear only change this list (see `useReviewSeen`): the regions stay open in the
 * Reader until someone settles them. The redo buttons queue the Reader's per-region redo for every
 * open region on the page that one can help.
 */
export const ReviewPagesSection: React.FC<{
  pages: ReviewPage[];
  failed: boolean;
  /** Rows cleared from the list that are still open; offered back at the foot. */
  clearedCount: number;
  isRead: (page: ReviewPage) => boolean;
  /** Pages with a redo being queued, by page ID. */
  busy: ReadonlyMap<string, ReviewRedo>;
  onOpenPage?: (path: string) => void;
  onMarkRead: (page: ReviewPage) => void;
  onClear: (page: ReviewPage) => void;
  onRestoreCleared: () => void;
  /** Absent when the user may not redo (a viewer). */
  onRedo?: (page: ReviewPage, type: ReviewRedo) => void;
  onRetry: () => void;
}> = ({
  pages,
  failed,
  clearedCount,
  isRead,
  busy,
  onOpenPage,
  onMarkRead,
  onClear,
  onRestoreCleared,
  onRedo,
  onRetry,
}) => {
  return (
    <Box
      component="section"
      aria-label="Needs review"
      sx={{ display: "flex", flexDirection: "column", minHeight: "100%" }}
    >
      {failed && (
        <Box
          role="alert"
          sx={{ px: 2, py: 1, display: "flex", alignItems: "center", gap: 1 }}
        >
          <Typography
            variant="body2"
            sx={{ color: "warning.main", flex: 1 }}
          >
            The review list could not be loaded
            {pages.length ? "; showing the last one." : "."}
          </Typography>
          <Button
            size="small"
            onClick={onRetry}
          >
            Retry
          </Button>
        </Box>
      )}
      {pages.length === 0 && !failed ? (
        <Box
          sx={{
            px: 2,
            py: 6,
            textAlign: "center",
            color: "text.secondary",
          }}
        >
          {clearedCount > 0
            ? "Nothing new to review."
            : "Nothing needs review."}
        </Box>
      ) : (
        <Table
          size="small"
          stickyHeader
        >
          <TableHead>
            <TableRow>
              <TableCell sx={{ px: 2 }}>Page</TableCell>
              <TableCell
                sx={{ px: 2 }}
                align="right"
              >
                <Box
                  component="span"
                  sx={{
                    position: "absolute",
                    width: 1,
                    height: 1,
                    overflow: "hidden",
                    clip: "rect(0 0 0 0)",
                  }}
                >
                  Actions
                </Box>
              </TableCell>
            </TableRow>
          </TableHead>
          <TableBody>
            {pages.map((page) => {
              const read = isRead(page);
              const location = pageLocation(page);
              const redoable = redoableRegions(page);
              const pending = busy.get(page.pageId);
              const redoButton = (type: ReviewRedo, label: string) =>
                onRedo && redoable.length > 0 ? (
                  <Tooltip
                    title={`Queue the Reader's ${type === "ocr" ? "OCR" : "translation"} redo for ${
                      redoable.length === 1
                        ? "the open region"
                        : `all ${redoable.length} open regions`
                    } on this page`}
                  >
                    <span>
                      <Button
                        size="small"
                        variant="text"
                        disabled={!!pending}
                        aria-label={`${label} for page ${page.pageNumber} of ${location}`}
                        startIcon={
                          pending === type ? (
                            <CircularProgress
                              size={12}
                              color="inherit"
                            />
                          ) : undefined
                        }
                        sx={{ textTransform: "none" }}
                        onClick={(e) => {
                          e.stopPropagation();
                          onRedo(page, type);
                        }}
                      >
                        {label}
                      </Button>
                    </span>
                  </Tooltip>
                ) : null;
              return (
                <TableRow
                  key={page.pageId}
                  onClick={() => onMarkRead(page)}
                  aria-label={`Page ${page.pageNumber} of ${location}${read ? "" : ", unread"}`}
                  sx={{
                    cursor: "pointer",
                    bgcolor: read ? "transparent" : "action.hover",
                    "&:last-child td, &:last-child th": { borderBottom: 0 },
                  }}
                >
                  <TableCell sx={{ px: 2 }}>
                    <Box
                      sx={{
                        display: "flex",
                        alignItems: "flex-start",
                        gap: 1.5,
                      }}
                    >
                      <Box
                        sx={{
                          width: 10,
                          height: 10,
                          borderRadius: "50%",
                          backgroundColor: REVIEW_COLOR,
                          boxShadow: read
                            ? "none"
                            : `0 0 6px ${REVIEW_COLOR}66`,
                          opacity: read ? 0.5 : 1,
                          flexShrink: 0,
                          mt: 0.6,
                        }}
                      />
                      <Box sx={{ minWidth: 0 }}>
                        <Typography
                          variant="body2"
                          sx={{ fontWeight: 600, fontSize: "13px" }}
                        >
                          Page {page.pageNumber} needs review
                        </Typography>
                        <Typography
                          variant="caption"
                          sx={{
                            display: "block",
                            color: "text.secondary",
                            fontSize: "12px",
                          }}
                        >
                          {reviewSummary(page)}
                        </Typography>
                        <Typography
                          variant="caption"
                          sx={{
                            display: "block",
                            color: "primary.main",
                            opacity: 0.8,
                            fontSize: "10px",
                            mt: 0.25,
                          }}
                        >
                          {[
                            page.seriesTitle || "Untitled series",
                            page.chapterNumber != null
                              ? `Ch.${page.chapterNumber}`
                              : page.chapterTitle || null,
                            `Page ${page.pageNumber}`,
                          ]
                            .filter(Boolean)
                            .join(" › ")}
                        </Typography>
                        <Box
                          sx={{
                            mt: 1,
                            display: "flex",
                            flexWrap: "wrap",
                            alignItems: "center",
                            gap: 0.5,
                          }}
                        >
                          <Button
                            size="small"
                            variant="outlined"
                            disabled={!onOpenPage}
                            aria-label={`Open page ${page.pageNumber} of ${location} in Reader`}
                            sx={{ textTransform: "none" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              onMarkRead(page);
                              onOpenPage?.(
                                readerPagePath(page.chapterId, page.pageNumber),
                              );
                            }}
                          >
                            Open in Reader
                          </Button>
                          {redoButton("translation", "Redo TL")}
                          {redoButton("ocr", "Redo OCR")}
                        </Box>
                      </Box>
                    </Box>
                  </TableCell>
                  <TableCell
                    sx={{ px: 2, verticalAlign: "top" }}
                    align="right"
                  >
                    <Tooltip title="Clear from this list">
                      <IconButton
                        size="small"
                        aria-label={`Clear page ${page.pageNumber} of ${location} from this list`}
                        sx={{ p: 0.25, mt: 0.25 }}
                        onClick={(e) => {
                          e.stopPropagation();
                          onClear(page);
                        }}
                      >
                        <ClearIcon sx={{ fontSize: 14 }} />
                      </IconButton>
                    </Tooltip>
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
      {clearedCount > 0 && (
        <Box
          sx={{
            mt: "auto",
            px: 2,
            py: 1,
            display: "flex",
            alignItems: "center",
            gap: 1,
            borderTop: 1,
            borderColor: "divider",
          }}
        >
          <Typography
            variant="caption"
            sx={{ color: "text.secondary", flex: 1 }}
          >
            {clearedCount} cleared{" "}
            {clearedCount === 1 ? "page still needs" : "pages still need"}{" "}
            review. A page comes back when it gets new review work.
          </Typography>
          <Button
            size="small"
            sx={{ textTransform: "none" }}
            onClick={onRestoreCleared}
          >
            Show again
          </Button>
        </Box>
      )}
    </Box>
  );
};
