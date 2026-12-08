import React, { useState, useEffect, useRef, useCallback } from "react";
import { useNavigate } from "react-router-dom";
import Box from "@mui/material/Box";
import CircularProgress from "@mui/material/CircularProgress";
import Typography from "@mui/material/Typography";
import type { User, Series, Chapter, Page } from "../types";
import { isOneshot } from "../types";
import { safeFetch, toSlug, getContextPath } from "../utils";
import CreateChapterDialog from "./CreateChapterDialog";
import ConfirmModal from "./ConfirmModal";
import ChapterHeader from "./ChapterHeader";
import MoveChapterDialog from "./MoveChapterDialog";
import ChapterPageGrid from "./ChapterPageGrid";
import ChapterDragOverlay from "./ChapterDragOverlay";
import { useToast } from "./ToastContext";
import { useUploadDispatch, type UploadQueueItem } from "./UploadContext";

interface ChapterGalleryProps {
  user: User;
  selectedSeries: Series | null;
  selectedChapter: Chapter | null;
  setSelectedChapter: React.Dispatch<React.SetStateAction<Chapter | null>>;
  pages: Page[];
  setPages: React.Dispatch<React.SetStateAction<Page[]>>;
  onSelectPage: (page: Page) => void;
  isLoadingDetails: boolean;
  mode: "light" | "dark";
  pagesTotalCount: number;
  hasMorePages: boolean;
  isLoadingMorePages: boolean;
  onLoadMorePages: () => void;
  /**
   * Refetches the loaded page batches in place after a mutation. Deliberately not a "reload":
   * emptying the list first collapses the grid and drops the user back at the top of a
   * chapter they were part-way down — the thing that made uploading a page disorienting.
   */
  refreshPages: () => Promise<void>;
  /** Page-number sort direction. Server-side, so it holds for the whole chapter. */
  sortAsc: boolean;
  onToggleSort: () => void;
  /** After a move (#218) the chapter is in another series; the header follows it. */
  onSeriesChanged?: (series: Series) => void;
}

export const ChapterGallery: React.FC<ChapterGalleryProps> = ({
  user,
  selectedSeries,
  selectedChapter,
  setSelectedChapter,
  pages,
  setPages,
  onSelectPage,
  isLoadingDetails,
  mode,
  pagesTotalCount,
  hasMorePages,
  isLoadingMorePages,
  onLoadMorePages,
  refreshPages,
  sortAsc,
  onToggleSort,
  onSeriesChanged,
}) => {
  const [showMove, setShowMove] = useState(false);
  const navigate = useNavigate();

  // Page-wide drag state
  const [dragCounter, setDragCounter] = useState(0);

  // Upload state from app-level context (survives route changes)
  const { addItems, updateItem } = useUploadDispatch();
  const [isImportingProject, setIsImportingProject] = useState(false);

  // Use global toast hook
  const { showToast } = useToast();

  // XHR upload wrapper to report progress percentages
  const uploadFileWithProgress = React.useCallback(
    (
      file: File,
      chapterId: string,
      pageNumber: number,
      onProgress: (progress: number) => void,
    ): Promise<Response> => {
      return new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        const context = getContextPath();
        const targetUrl = context + "/api/images";

        xhr.open("POST", targetUrl);
        xhr.setRequestHeader("Authorization", `Bearer ${user.token}`);

        xhr.upload.onprogress = (event) => {
          if (event.lengthComputable) {
            const percent = Math.round((event.loaded / event.total) * 100);
            onProgress(percent);
          }
        };

        xhr.onload = () => {
          const isOk = xhr.status >= 200 && xhr.status < 300;
          const response = {
            ok: isOk,
            status: xhr.status,
            statusText: xhr.statusText,
            text: () => Promise.resolve(xhr.responseText),
            json: () => {
              try {
                return Promise.resolve(JSON.parse(xhr.responseText || "{}"));
              } catch {
                return Promise.resolve({});
              }
            },
          } as unknown as Response;
          resolve(response);
        };

        xhr.onerror = () => reject(new Error("Network error during upload"));
        xhr.onabort = () => reject(new Error("Upload aborted"));

        const formData = new FormData();
        formData.append("chapterId", chapterId);
        formData.append("pageNumber", pageNumber.toString());
        formData.append("file", file);

        xhr.send(formData);
      });
    },
    [user.token],
  );

  // Confirm modal state
  const [confirmModal, setConfirmModal] = useState<{
    isOpen: boolean;
    title: string;
    message: string;
    confirmText?: string;
    isDangerous?: boolean;
    onConfirm: () => void;
  }>({
    isOpen: false,
    title: "",
    message: "",
    onConfirm: () => {},
  });

  const closeConfirmModal = () =>
    setConfirmModal((prev) => ({ ...prev, isOpen: false }));

  // Chapter editing modal state
  const [showEditModal, setShowEditModal] = useState(false);
  const [editCounter, setEditCounter] = useState(0);

  // Every page-list refresh below is chapter-scoped and awaited, and the chapter id it
  // was issued for is fixed in the callback's closure. Navigating to another chapter
  // mid-flight would otherwise let the previous chapter's response land in the new
  // chapter's view — an upload of 30 files takes long enough for that to be ordinary
  // rather than exotic. The ref tracks what is selected *now*, so a late response can
  // tell whether it is still wanted.
  const selectedChapterIdRef = useRef(selectedChapter?.id);
  useEffect(() => {
    selectedChapterIdRef.current = selectedChapter?.id;
  }, [selectedChapter?.id]);

  const processUploadedFiles = React.useCallback(
    async (files: FileList) => {
      if (!selectedChapter) return;

      const newItems: UploadQueueItem[] = [];
      const now = Date.now();
      for (let i = 0; i < files.length; i++) {
        const file = files.item(i);
        if (file) {
          newItems.push({
            id: `${file.name}-${now}-${i}`,
            name: file.name,
            progress: 0,
            status: "pending",
          });
        }
      }

      if (newItems.length === 0) return;

      addItems(newItems);

      // `pages` is the loaded prefix (25 per batch), so numbering from its length restarts
      // at 26 on any chapter longer than one batch and collides with pages that already
      // exist. `pagesTotalCount` is the chapter's real length; page numbers are contiguous
      // from 1, so the count is also the highest number in use.
      let nextNum = pagesTotalCount + 1;
      let successCount = 0;
      let failCount = 0;

      for (let i = 0; i < files.length; i++) {
        const file = files.item(i);
        if (!file) continue;

        const queueItem = newItems.at(i);
        if (!queueItem) continue;
        const queueItemId = queueItem.id;

        updateItem(queueItemId, { status: "uploading" });

        try {
          const res = await uploadFileWithProgress(
            file,
            selectedChapter.id,
            nextNum,
            (progress) => {
              updateItem(queueItemId, { progress });
            },
          );

          if (res.ok) {
            nextNum++;
            successCount++;
            updateItem(queueItemId, { status: "completed", progress: 100 });
          } else {
            throw new Error(`Upload returned status ${res.status}`);
          }
        } catch (err) {
          console.error("Failed to upload page:", err);
          failCount++;
          updateItem(queueItemId, {
            status: "failed",
            error: err instanceof Error ? err.message : String(err),
          });
          showToast(`Failed to upload ${file.name}`, "error");
        }
      }

      // Refresh pages list automatically at the end
      try {
        await refreshPages();
        if (selectedChapterIdRef.current !== selectedChapter.id) return;
        if (successCount > 0) {
          showToast(`Successfully uploaded ${successCount} page(s)`, "success");
        }
        if (failCount > 0) {
          showToast(`Failed to upload ${failCount} page(s)`, "error");
        }
      } catch (err) {
        console.error("Error refreshing pages:", err);
      }
    },
    [
      selectedChapter,
      pagesTotalCount,
      refreshPages,
      uploadFileWithProgress,
      showToast,
      addItems,
      updateItem,
    ],
  );

  // Bind window-wide drag and drop events
  const processUploadedFilesRef = useRef(processUploadedFiles);
  useEffect(() => {
    processUploadedFilesRef.current = processUploadedFiles;
  }, [processUploadedFiles]);

  useEffect(() => {
    const handleDragEnter = (e: DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setDragCounter((prev) => prev + 1);
    };

    const handleDragLeave = (e: DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setDragCounter((prev) => Math.max(0, prev - 1));
    };

    const handleDragOver = (e: DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
    };

    const handleDrop = (e: DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setDragCounter(0);
      const files = e.dataTransfer?.files;
      if (files && files.length > 0) {
        processUploadedFilesRef.current(files);
      }
    };

    window.addEventListener("dragenter", handleDragEnter);
    window.addEventListener("dragleave", handleDragLeave);
    window.addEventListener("dragover", handleDragOver);
    window.addEventListener("drop", handleDrop);

    return () => {
      window.removeEventListener("dragenter", handleDragEnter);
      window.removeEventListener("dragleave", handleDragLeave);
      window.removeEventListener("dragover", handleDragOver);
      window.removeEventListener("drop", handleDrop);
    };
  }, []);

  const handleFileUpload = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (files) processUploadedFiles(files);
  };

  const handleProjectImportUpload = async (
    e: React.ChangeEvent<HTMLInputElement>,
  ) => {
    // #205: several page projects at once -- the page-NNN.zip files of a chapter project export
    // -- go in name order, one at a time, since each import appends the next page.
    const files = Array.from(e.target.files ?? []).sort((a, b) =>
      a.name.localeCompare(b.name, undefined, { numeric: true }),
    );
    if (files.length === 0 || !selectedChapter || !user) return;

    // Reset input value so onChange triggers again for same file if needed
    e.target.value = "";

    setIsImportingProject(true);
    showToast(
      files.length > 1
        ? `Importing ${files.length} page projects...`
        : "Importing project layers...",
      "info",
    );

    let imported = 0;
    try {
      for (const file of files) {
        const formData = new FormData();
        formData.append("file", file);
        const res = await safeFetch(
          `/api/chapters/${selectedChapter.id}/import-project`,
          {
            method: "POST",
            headers: {
              Authorization: `Bearer ${user.token}`,
            },
            body: formData,
          } as RequestInit,
        );
        if (!res.ok) {
          const errData = await res.json().catch(() => ({}));
          const reason = errData.message || "Failed to import project";
          // Stop at the first failure: the pages after it would land one slot early.
          showToast(
            files.length > 1
              ? `${file.name}: ${reason} (${imported} of ${files.length} imported)`
              : reason,
            "error",
          );
          break;
        }
        imported += 1;
      }
      if (imported === files.length) {
        showToast(
          files.length > 1
            ? `Imported ${files.length} page projects.`
            : "Project imported successfully!",
          "success",
        );
      }
    } catch (err) {
      console.error(err);
      showToast(
        err instanceof Error ? err.message : "Error importing project",
        "error",
      );
    } finally {
      if (imported > 0) await refreshPages();
      setIsImportingProject(false);
    }
  };

  const handleReexportChapterZip = useCallback(async () => {
    if (!selectedChapter) return;
    try {
      const res = await safeFetch(
        `/api/series/chapters/${selectedChapter.id}/export?format=zip&force=true`,
        {
          headers: { Authorization: `Bearer ${user.token}` },
        },
      );

      if (!res.ok) {
        throw new Error("Failed to export chapter zip");
      }

      const contentType = res.headers.get("content-type");
      if (
        res.status === 202 ||
        (contentType && contentType.includes("application/json"))
      ) {
        const data = await res.json();
        showToast(
          data.message ||
            "Export started in the background. You will be notified when it is ready.",
          "info",
        );
        return;
      }

      const blob = await res.blob();
      const url = window.URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `chapter-${selectedChapter.chapterNumber}.zip`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      window.URL.revokeObjectURL(url);
    } catch (error) {
      console.error(error);
      showToast("Error exporting chapter", "error");
    }
  }, [selectedChapter, user.token, showToast]);

  const handleClearExports = useCallback(async () => {
    if (!selectedChapter) return;
    setConfirmModal({
      isOpen: true,
      title: "Clear Exports",
      message: "Are you sure you want to clear all exports for this chapter?",
      confirmText: "Clear Exports",
      isDangerous: true,
      onConfirm: async () => {
        closeConfirmModal();
        try {
          const res = await safeFetch(
            `/api/series/chapters/${selectedChapter.id}/exports`,
            {
              method: "DELETE",
              headers: { Authorization: `Bearer ${user.token}` },
            },
          );
          if (res.ok) {
            showToast("Cleared chapter exports successfully", "success");
          } else {
            showToast("Failed to clear exports", "error");
          }
        } catch (error) {
          console.error(error);
          showToast("Error clearing exports", "error");
        }
      },
    });
  }, [selectedChapter, user.token, showToast, setConfirmModal]);

  // #205: `zip` packages the rendered pages; `project` packages the chapter as editable page
  // projects in one flat archive (index.json + pages/NNN/), which "Import project (ZIP)" reads back.
  const requestChapterExport = useCallback(
    async (format: "zip" | "project") => {
      if (!selectedChapter) return;
      try {
        const res = await safeFetch(
          `/api/series/chapters/${selectedChapter.id}/export?format=${format}`,
          {
            headers: { Authorization: `Bearer ${user.token}` },
          },
        );

        if (!res.ok) {
          throw new Error("Failed to export chapter zip");
        }

        const contentType = res.headers.get("content-type");
        if (
          res.status === 202 ||
          (contentType && contentType.includes("application/json"))
        ) {
          const data = await res.json();
          showToast(
            data.message ||
              "Export started in the background. You will be notified when it is ready.",
            "info",
          );
          return;
        }

        const blob = await res.blob();
        const url = window.URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = `chapter-${selectedChapter.chapterNumber}${format === "project" ? "-project" : ""}.zip`;
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
        window.URL.revokeObjectURL(url);
      } catch (error) {
        console.error(error);
        showToast("Error exporting chapter", "error");
      }
    },
    [selectedChapter, user.token, showToast],
  );
  const handleExportChapterZip = useCallback(
    () => requestChapterExport("zip"),
    [requestChapterExport],
  );
  const handleExportChapterProject = useCallback(
    () => requestChapterExport("project"),
    [requestChapterExport],
  );

  if (isLoadingDetails || !selectedSeries || !selectedChapter) {
    return (
      <Box
        sx={{
          display: "flex",
          justifyContent: "center",
          alignItems: "center",
          minHeight: "60vh",
          flexDirection: "column",
          gap: 2,
        }}
      >
        <CircularProgress />
        <Typography>Loading chapter details...</Typography>
      </Box>
    );
  }

  // A one-shot has no series page: back and delete go to the library.
  const seriesPath = isOneshot(selectedSeries)
    ? "/"
    : `/series/${selectedSeries.id}/${toSlug(selectedSeries.title)}`;

  const handleDeleteChapter = () => {
    setConfirmModal({
      isOpen: true,
      title: "Delete Chapter",
      message:
        "Are you sure you want to delete this chapter? This cannot be undone.",
      confirmText: "Delete Chapter",
      isDangerous: true,
      onConfirm: async () => {
        closeConfirmModal();
        try {
          // The chapter routes live under /api/series; /api/chapters/{id} has no DELETE.
          const res = await safeFetch(
            `/api/series/chapters/${selectedChapter.id}`,
            {
              method: "DELETE",
              headers: { Authorization: `Bearer ${user.token}` },
            },
          );
          if (res.ok) {
            showToast("Chapter deleted successfully", "success");
            setSelectedChapter(null);
            // Deleting a one-shot's chapter deletes the one-shot too.
            navigate(seriesPath);
          } else if (res.status === 403) {
            showToast(
              "You don't have permission to delete this chapter.",
              "error",
            );
          } else {
            showToast("Failed to delete chapter", "error");
          }
        } catch (err) {
          console.error("Error deleting chapter:", err);
          showToast("Error deleting chapter", "error");
        }
      },
    });
  };

  const handleDeletePage = (pageId: string) => {
    setConfirmModal({
      isOpen: true,
      title: "Delete Page",
      message:
        "Are you sure you want to delete this page? This will also delete all associated panels, OCR regions, and translations.",
      confirmText: "Delete Page",
      isDangerous: true,
      onConfirm: async () => {
        closeConfirmModal();
        try {
          const res = await safeFetch(`/api/pages/${pageId}`, {
            method: "DELETE",
            headers: { Authorization: `Bearer ${user.token}` },
          });
          if (res.ok) {
            // Filter locally
            setPages((prev) => prev.filter((p) => p.id !== pageId));
            showToast("Page deleted successfully", "success");
            // Re-fetch to verify orders
            if (selectedChapter) {
              await refreshPages();
            }
          } else if (res.status === 403) {
            showToast(
              "You don't have permission to delete this page.",
              "error",
            );
          } else {
            showToast("Failed to delete page", "error");
          }
        } catch (err) {
          console.error("Error deleting page:", err);
          showToast("Error deleting page", "error");
        }
      },
    });
  };

  const handleMovePage = async (index: number, direction: "left" | "right") => {
    if (!selectedChapter) return;
    const newIndex = direction === "left" ? index - 1 : index + 1;
    const total = pagesTotalCount || pages.length;
    if (newIndex < 0 || newIndex >= total) return;

    // The reorder endpoint takes the chapter's COMPLETE ordered page list and rejects
    // anything else (`pageIds.size() != pages.size()` → 400). `pages` is one 25-page batch,
    // so on a longer chapter the old code PUT a truncated list and every move failed and
    // snapped back — the disabled "move right" on the last loaded page was the visible
    // corner of that, not the whole of it. Pull the full ordering first when short.
    let ordered = pages;
    if (pages.length < total) {
      try {
        const res = await safeFetch(
          `/api/chapters/${selectedChapter.id}/pages?page=0&size=${total}&sortDir=${
            sortAsc ? "asc" : "desc"
          }`,
          { headers: { Authorization: `Bearer ${user.token}` } },
        );
        if (!res.ok) throw new Error("Failed to load full page order");
        const data = (await res.json()) as { content?: Page[] };
        ordered = data.content ?? [];
      } catch (err) {
        console.error("Error loading pages for reorder:", err);
        showToast("Could not reorder pages", "error");
        return;
      }
    }
    if (newIndex >= ordered.length) return;

    // Swap locally for instant feedback using splice to avoid dynamic bracket notation lint warning
    const updatedPages = [...ordered];
    const [moved] = updatedPages.splice(index, 1);
    updatedPages.splice(newIndex, 0, moved);

    // `index`/`newIndex` are positions in the grid, which is the reverse of page-number order
    // when the sort is descending — but page numbers, and the id list the reorder endpoint
    // expects, are always ascending. Renumbering the display order directly would write the
    // chapter back to front.
    const ascending = sortAsc ? updatedPages : [...updatedPages].reverse();
    const renumbered = ascending.map((p, idx) => ({
      ...p,
      pageNumber: idx + 1,
    }));
    setPages(sortAsc ? renumbered : [...renumbered].reverse());

    try {
      const res = await safeFetch(
        `/api/chapters/${selectedChapter.id}/pages/reorder`,
        {
          method: "PUT",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${user.token}`,
          },
          body: JSON.stringify(renumbered.map((p) => p.id)),
        },
      );
      if (!res.ok) {
        throw new Error("Failed to save reorder on backend");
      }
    } catch (err) {
      console.error("Error saving page order:", err);
      // Revert if error
      if (selectedChapter) {
        refreshPages().catch((fetchErr) =>
          console.error("Error reverting page order:", fetchErr),
        );
      }
    }
  };

  return (
    <Box
      sx={{
        maxWidth: 1200,
        mx: "auto",
        width: "100%",
        px: { xs: 2, sm: 3 },
        py: 3,
      }}
    >
      <ChapterHeader
        user={user}
        selectedSeries={selectedSeries}
        selectedChapter={selectedChapter}
        onBack={() => {
          setSelectedChapter(null);
          navigate(seriesPath);
        }}
        onEditClick={() => {
          setShowEditModal(true);
          setEditCounter((c) => c + 1);
        }}
        onImportClick={() =>
          document.getElementById("project-import-upload")?.click()
        }
        onExportClick={handleExportChapterZip}
        onExportProjectClick={handleExportChapterProject}
        onReexportClick={handleReexportChapterZip}
        onClearExportsClick={handleClearExports}
        onUploadClick={() => document.getElementById("file-upload")?.click()}
        onDeleteClick={handleDeleteChapter}
        onMoveClick={() => setShowMove(true)}
        isImporting={isImportingProject}
        mode={mode}
      />

      {/* Hidden file input for browsing */}
      <input
        id="file-upload"
        type="file"
        multiple
        accept="image/*"
        style={{ display: "none" }}
        onChange={handleFileUpload}
      />
      <input
        id="project-import-upload"
        type="file"
        multiple
        accept=".zip"
        style={{ display: "none" }}
        onChange={handleProjectImportUpload}
      />

      <ChapterPageGrid
        pages={pages}
        totalCount={pagesTotalCount}
        hasMore={hasMorePages}
        isLoadingMore={isLoadingMorePages}
        onLoadMore={onLoadMorePages}
        sortAsc={sortAsc}
        onToggleSort={onToggleSort}
        onDeletePage={handleDeletePage}
        onMovePage={handleMovePage}
        onSelectPage={(p) => {
          onSelectPage(p);
          navigate(
            `/chapters/${selectedChapter.id}/${toSlug(selectedChapter.title || `chapter-${selectedChapter.chapterNumber}`)}/reader/${p.pageNumber}`,
          );
        }}
        onNavigate={navigate}
      />

      <ChapterDragOverlay
        visible={dragCounter > 0}
        chapterNumber={selectedChapter.chapterNumber}
      />

      {/* Confirm Modal */}
      <MoveChapterDialog
        open={showMove}
        onClose={() => setShowMove(false)}
        user={user}
        chapter={selectedChapter}
        series={selectedSeries}
        onMoved={(result) => {
          setSelectedChapter(result.chapter);
          onSeriesChanged?.(result.series);
          showToast(
            `Moved to ${isOneshot(result.series) ? "the library as a one-shot" : result.series.title}`,
            "success",
          );
        }}
      />
      <ConfirmModal
        isOpen={confirmModal.isOpen}
        title={confirmModal.title}
        message={confirmModal.message}
        confirmText={confirmModal.confirmText}
        isDangerous={confirmModal.isDangerous}
        onConfirm={confirmModal.onConfirm}
        onCancel={closeConfirmModal}
      />

      <CreateChapterDialog
        key={selectedChapter?.id ?? `edit-${editCounter}`}
        open={showEditModal}
        editingChapter={selectedChapter}
        user={user}
        selectedSeries={selectedSeries}
        chapters={[]}
        onClose={() => {
          setShowEditModal(false);
        }}
        onSuccess={(data) => {
          setSelectedChapter(data);
        }}
        onError={(msg) => {
          showToast(msg, "error");
        }}
      />

      {/* Toasts rendered globally by ToastProvider in App.tsx */}
    </Box>
  );
};

export default React.memo(ChapterGallery);
