import React from "react";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import type { ReviewPage } from "../hooks/useReviewPages";
import { readerPagePath } from "../utils/readerPath";

const pageLocation = (page: ReviewPage) => {
  const chapter =
    page.chapterNumber != null
      ? `Ch. ${page.chapterNumber}${page.chapterTitle ? ` · ${page.chapterTitle}` : ""}`
      : page.chapterTitle || "Chapter";
  return `${page.seriesTitle || "Untitled series"} · ${chapter}`;
};

/**
 * The notification drawer's "Needs review" list (#421; refusal plan §7): one row per page with
 * unresolved regions, keyed by page ID, linking to the Reader. Not a job and not a dismissable
 * notification: a row stays until the page's review is done, and resolving the page never
 * rewrites a job's history.
 */
export const ReviewPagesSection: React.FC<{
  pages: ReviewPage[];
  failed: boolean;
  onOpenPage?: (path: string) => void;
  onRetry: () => void;
}> = ({ pages, failed, onOpenPage, onRetry }) => {
  return (
    <Box
      component="section"
      aria-label="Needs review"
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
          Nothing needs review.
        </Box>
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
                borderBottom: 1,
                borderColor: "divider",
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
                onClick={() =>
                  onOpenPage?.(readerPagePath(page.chapterId, page.pageNumber))
                }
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
