import React from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import type { ReviewPage } from "./QueueManager";

/** The Reader path for a page: `/chapters/{id}/reader/{pageNumber}`. */
const reviewPagePath = (page: ReviewPage) =>
  `/chapters/${page.chapterId}/reader/${page.pageNumber}`;

const pageLocation = (page: ReviewPage) => {
  const chapter =
    page.chapterNumber != null
      ? `Ch. ${page.chapterNumber}${page.chapterTitle ? ` · ${page.chapterTitle}` : ""}`
      : page.chapterTitle || "Chapter";
  return `${page.seriesTitle || "Untitled series"} · ${chapter}`;
};

/**
 * The Queue's "Needs review" bucket (refusal plan §7): one row per page with unresolved regions,
 * keyed by page ID, linking to the Reader. Not a job: no Retry, Pause or Delete here, and resolving
 * the page there never rewrites a job's history.
 */
export const ReviewPagesSection: React.FC<{
  pages: ReviewPage[];
  failed: boolean;
  onOpenPage?: (path: string) => void;
  onRetry: () => void;
  /** In the All view an empty bucket takes no room. */
  hideWhenEmpty: boolean;
}> = ({ pages, failed, onOpenPage, onRetry, hideWhenEmpty }) => {
  if (hideWhenEmpty && pages.length === 0 && !failed) return null;
  return (
    <Box
      component="section"
      aria-label="Needs review"
      sx={{ borderBottom: 1, borderColor: "divider" }}
    >
      <Typography
        component="h3"
        sx={{
          px: 2,
          pt: 1.25,
          pb: 0.5,
          fontSize: "0.875rem",
          fontWeight: 600,
        }}
      >
        Needs review
      </Typography>
      {failed && (
        <Box
          role="alert"
          sx={{ px: 2, pb: 1, display: "flex", alignItems: "center", gap: 1 }}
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
        <Typography
          variant="body2"
          sx={{ px: 2, pb: 1.25, color: "text.secondary" }}
        >
          Nothing needs review.
        </Typography>
      ) : (
        <Box
          role="list"
          sx={{ pb: 0.5 }}
        >
          {pages.map((page) => (
            <Box
              role="listitem"
              key={page.pageId}
              sx={{
                display: "flex",
                alignItems: "center",
                gap: 1,
                px: 2,
                py: 0.75,
              }}
            >
              <Box sx={{ flex: 1, minWidth: 0 }}>
                <Typography
                  sx={{
                    fontSize: "0.8125rem",
                    fontWeight: 600,
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {pageLocation(page)}
                </Typography>
                <Typography
                  variant="body2"
                  sx={{ color: "text.secondary", fontSize: "0.75rem" }}
                >
                  Page {page.pageNumber} · {page.openRegions}{" "}
                  {page.openRegions === 1 ? "region" : "regions"} to review
                </Typography>
              </Box>
              <Button
                size="small"
                variant="outlined"
                disabled={!onOpenPage}
                aria-label={`Open page ${page.pageNumber} of ${pageLocation(page)} in Reader`}
                onClick={() => onOpenPage?.(reviewPagePath(page))}
                sx={{ textTransform: "none", flexShrink: 0 }}
              >
                Open in Reader
              </Button>
            </Box>
          ))}
        </Box>
      )}
    </Box>
  );
};
