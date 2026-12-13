import React, { useState } from "react";
import Badge from "@mui/material/Badge";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import CircularProgress from "@mui/material/CircularProgress";
import Drawer from "@mui/material/Drawer";
import IconButton from "@mui/material/IconButton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import NotificationsIcon from "@mui/icons-material/Notifications";
import DoneAllIcon from "@mui/icons-material/DoneAll";
import ClearAllIcon from "@mui/icons-material/ClearAll";
import ClearIcon from "@mui/icons-material/Clear";
import CloseIcon from "@mui/icons-material/Close";
import { useNotifications, type Notification } from "./useNotifications";
import { safeFetch } from "../utils";
import { useReviewPages } from "../hooks/useReviewPages";
import { ReviewPagesSection } from "./NotificationReview";
import { notificationPagePath } from "../utils/readerPath";
import { useToast } from "./ToastContext";
import ConfirmModal from "./ConfirmModal";

const severityColor: Record<Notification["type"], string> = {
  SUCCESS: "#4caf50",
  EXPORT_SUCCESS: "#4caf50",
  ERROR: "#f44336",
  WARNING: "#ff9800",
  INFO: "#2196f3",
};

type Tab = "activity" | "review";

interface Props {
  forceOpen: boolean;
  onRequestOpen: () => void;
  onClose: () => void;
  token?: string | null;
  /** Close the drawer and open a Reader path. */
  onOpenPage?: (path: string) => void;
}

/**
 * Two kinds of notification (#421): activity (a page finished, failed or wants attention: each
 * one dismissable, each that names a page opens it) and "Needs review" (pages with open regions,
 * from the server's current state: a row stays until the review is done, across restarts).
 */
export const NotificationCenter: React.FC<Props> = ({
  forceOpen,
  onRequestOpen,
  onClose,
  token,
  onOpenPage,
}) => {
  const {
    notifications,
    unreadCount,
    markAsRead,
    markAllAsRead,
    clearAll,
    dismissNotification,
    subscribe,
  } = useNotifications();
  const { showToast } = useToast();
  const review = useReviewPages(token, subscribe, forceOpen);
  const [tab, setTab] = useState<Tab>("activity");
  const [downloadingId, setDownloadingId] = useState<string | null>(null);

  const [confirmModal, setConfirmModal] = useState<{
    isOpen: boolean;
    title: string;
    message: string;
    isDangerous: boolean;
    action: () => void;
  }>({
    isOpen: false,
    title: "",
    message: "",
    isDangerous: false,
    action: () => {},
  });

  const handleClearAll = () => {
    setConfirmModal({
      isOpen: true,
      title: "Clear All Notifications",
      message:
        "Are you sure you want to clear all activity notifications? This cannot be undone. Pages that need review stay listed until their review is done.",
      isDangerous: true,
      action: () => {
        setConfirmModal((prev) => ({ ...prev, isOpen: false }));
        clearAll();
      },
    });
  };

  const handleDownload = async (
    exportId: string,
    seriesTitle?: string,
    chapterNumber?: string,
  ) => {
    setDownloadingId(exportId);
    try {
      let authToken = token;
      if (!authToken) {
        const storedUser = localStorage.getItem("manga_user");
        if (!storedUser) {
          showToast(
            "You're signed out — please log in again to download.",
            "error",
          );
          return;
        }
        try {
          authToken = JSON.parse(storedUser).token;
        } catch {
          showToast(
            "Couldn't read your session — please log in again.",
            "error",
          );
          return;
        }
      }
      const res = await safeFetch(
        `/api/series/chapters/exports/${exportId}/download`,
        {
          headers: { Authorization: `Bearer ${authToken}` },
        },
      );
      if (res.ok) {
        const blob = await res.blob();
        const url = window.URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        // #205: a project export's id ends in "-project".
        const kind = exportId.endsWith("-project") ? " (project)" : "";
        a.download = `${seriesTitle || "chapter"} - Chapter ${chapterNumber || "export"}${kind}.zip`;
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
        window.URL.revokeObjectURL(url);
      } else if (res.status === 404) {
        showToast(
          "This export has expired or was already cleaned up.",
          "error",
        );
      } else {
        showToast("Failed to download export", "error");
      }
    } catch (err) {
      console.error("Error downloading export", err);
      showToast("Error downloading export", "error");
    } finally {
      setDownloadingId(null);
    }
  };

  const formatTime = (timestamp: number) => {
    const d = new Date(timestamp);
    const today = new Date();
    const isToday = d.toDateString() === today.toDateString();
    const time = d.toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
    });
    return isToday ? time : `${d.toLocaleDateString()} ${time}`;
  };

  return (
    <>
      <IconButton
        onClick={onRequestOpen}
        color="inherit"
        size="small"
        aria-label="Notifications"
        title="Notifications"
      >
        <Badge
          badgeContent={unreadCount + review.pages.length}
          color="primary"
          invisible={unreadCount + review.pages.length === 0}
        >
          <NotificationsIcon />
        </Badge>
      </IconButton>

      <ConfirmModal
        isOpen={confirmModal.isOpen}
        title={confirmModal.title}
        message={confirmModal.message}
        isDangerous={confirmModal.isDangerous}
        onConfirm={confirmModal.action}
        onCancel={() => setConfirmModal((prev) => ({ ...prev, isOpen: false }))}
      />

      <Drawer
        anchor="right"
        open={forceOpen}
        onClose={onClose}
        slotProps={{ paper: { sx: { width: { xs: "100vw", sm: 520 } } } }}
      >
        <Box sx={{ display: "flex", flexDirection: "column", height: "100%" }}>
          <Box
            sx={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              px: 2,
              py: 1,
              borderBottom: 1,
              borderColor: "divider",
            }}
          >
            <Typography
              variant="h6"
              sx={{ fontSize: "16px", fontWeight: 600 }}
            >
              Notifications
            </Typography>
            <Box sx={{ display: "flex", gap: 1 }}>
              {tab === "activity" && (
                <>
                  <Tooltip title="Mark All Read">
                    <IconButton
                      size="small"
                      onClick={markAllAsRead}
                    >
                      <DoneAllIcon fontSize="small" />
                    </IconButton>
                  </Tooltip>
                  <Tooltip title="Clear All">
                    <IconButton
                      size="small"
                      onClick={handleClearAll}
                    >
                      <ClearAllIcon fontSize="small" />
                    </IconButton>
                  </Tooltip>
                </>
              )}
              <Tooltip title="Close">
                <IconButton
                  size="small"
                  onClick={onClose}
                >
                  <CloseIcon fontSize="small" />
                </IconButton>
              </Tooltip>
            </Box>
          </Box>

          <Box
            role="tablist"
            aria-label="Notification kinds"
            sx={{
              display: "flex",
              gap: 0.5,
              px: 2,
              borderBottom: 1,
              borderColor: "divider",
            }}
          >
            {(
              [
                {
                  key: "activity",
                  label: "Activity",
                  count: unreadCount,
                },
                {
                  key: "review",
                  label: "Needs review",
                  count: review.pages.length,
                },
              ] as { key: Tab; label: string; count: number }[]
            ).map((t) => {
              const active = tab === t.key;
              return (
                <Box
                  key={t.key}
                  component="button"
                  role="tab"
                  aria-selected={active}
                  aria-label={`${t.label} ${t.count}`}
                  onClick={() => setTab(t.key)}
                  sx={{
                    all: "unset",
                    cursor: "pointer",
                    px: 1,
                    py: 1,
                    fontSize: "0.8125rem",
                    fontWeight: 600,
                    color: active ? "text.primary" : "text.secondary",
                    borderBottom: "2px solid",
                    borderColor: active ? "primary.main" : "transparent",
                    "&:focus-visible": {
                      outline: "2px solid",
                      outlineColor: "primary.main",
                      outlineOffset: -2,
                    },
                  }}
                >
                  {t.label}
                  <Box
                    component="span"
                    sx={{
                      ml: 0.75,
                      color:
                        t.key === "review" && t.count > 0
                          ? "warning.main"
                          : "text.secondary",
                      fontWeight: 500,
                    }}
                  >
                    {t.count}
                  </Box>
                </Box>
              );
            })}
          </Box>

          {tab === "review" ? (
            <Box sx={{ flex: 1, overflowY: "auto" }}>
              <ReviewPagesSection
                pages={review.pages}
                failed={review.failed}
                onOpenPage={onOpenPage}
                onRetry={review.refresh}
              />
            </Box>
          ) : notifications.length === 0 ? (
            <Box
              sx={{
                flex: 1,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                color: "text.secondary",
              }}
            >
              No notifications
            </Box>
          ) : (
            <Box sx={{ flex: 1, overflowY: "auto" }}>
              <Table
                size="small"
                stickyHeader
              >
                <TableHead>
                  <TableRow>
                    <TableCell sx={{ px: 2 }}>Notification</TableCell>
                    <TableCell
                      sx={{ px: 2 }}
                      align="right"
                    >
                      Time
                    </TableCell>
                  </TableRow>
                </TableHead>
                <TableBody>
                  {notifications.map((n: Notification) => {
                    const color = severityColor[n.type] || "#2196f3";
                    const pagePath = notificationPagePath(n);
                    return (
                      <TableRow
                        key={n.id}
                        onClick={() => markAsRead(n.id)}
                        sx={{
                          cursor: "pointer",
                          bgcolor: n.read ? "transparent" : "action.hover",
                          "&:last-child td, &:last-child th": {
                            borderBottom: 0,
                          },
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
                                backgroundColor: color,
                                boxShadow: n.read
                                  ? "none"
                                  : `0 0 6px ${color}66`,
                                flexShrink: 0,
                                mt: 0.6,
                              }}
                            />
                            <Box>
                              <Typography
                                variant="body2"
                                sx={{ fontWeight: 600, fontSize: "13px" }}
                              >
                                {n.title}
                              </Typography>
                              <Typography
                                variant="caption"
                                sx={{
                                  display: "block",
                                  color: "text.secondary",
                                  fontSize: "12px",
                                }}
                              >
                                {n.message}
                              </Typography>
                              {n.context && (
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
                                    n.context.seriesTitle,
                                    n.context.chapterNumber
                                      ? `Ch.${n.context.chapterNumber}`
                                      : null,
                                    n.context.pageNumber
                                      ? `Page ${n.context.pageNumber}`
                                      : null,
                                  ]
                                    .filter(Boolean)
                                    .join(" › ")}
                                </Typography>
                              )}
                              {pagePath && (
                                <Box sx={{ mt: 1 }}>
                                  <Button
                                    size="small"
                                    variant="outlined"
                                    disabled={!onOpenPage}
                                    aria-label={`Open page ${n.context?.pageNumber} in Reader`}
                                    sx={{ textTransform: "none" }}
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      markAsRead(n.id);
                                      onOpenPage?.(pagePath);
                                    }}
                                  >
                                    Open in Reader
                                  </Button>
                                </Box>
                              )}
                              {n.type === "EXPORT_SUCCESS" &&
                                n.context?.exportId && (
                                  <Box sx={{ mt: 1 }}>
                                    <Button
                                      size="small"
                                      variant="outlined"
                                      disabled={
                                        downloadingId === n.context.exportId
                                      }
                                      startIcon={
                                        downloadingId === n.context.exportId ? (
                                          <CircularProgress
                                            size={12}
                                            color="inherit"
                                          />
                                        ) : undefined
                                      }
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        handleDownload(
                                          n.context!.exportId!,
                                          n.context?.seriesTitle,
                                          n.context?.chapterNumber,
                                        );
                                      }}
                                    >
                                      {downloadingId === n.context.exportId
                                        ? "Downloading…"
                                        : "Download ZIP"}
                                    </Button>
                                  </Box>
                                )}
                            </Box>
                          </Box>
                        </TableCell>
                        <TableCell
                          sx={{ px: 2 }}
                          align="right"
                        >
                          <Typography
                            variant="caption"
                            sx={{
                              display: "block",
                              color: "text.disabled",
                              fontSize: "11px",
                            }}
                          >
                            {formatTime(n.timestamp)}
                          </Typography>
                          <Tooltip title="Dismiss">
                            <IconButton
                              size="small"
                              sx={{ p: 0.25, mt: 0.25 }}
                              onClick={(e) => {
                                e.stopPropagation();
                                dismissNotification(n.id);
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
            </Box>
          )}
        </Box>
      </Drawer>
    </>
  );
};

export default NotificationCenter;
