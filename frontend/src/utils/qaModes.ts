/** How quality check looks at a page; the values are the backend's. */
export const QA_MODE_OPTIONS = [
  { value: "auto", label: "Automatic" },
  { value: "llm", label: "Text only" },
  { value: "vlm", label: "Vision only" },
  { value: "hybrid", label: "Text and vision" },
  { value: "none", label: "Off" },
] as const;

/** Why a QA model is not used under `mode`, or null when it may be. */
export const qaOffReason = (
  mode: string | undefined,
  kind: "llm" | "vlm",
): string | null => {
  if (mode === "none") return "Quality check is off.";
  if (mode === "llm" && kind === "vlm")
    return "Not used: quality check reads text only.";
  if (mode === "vlm" && kind === "llm")
    return "Not used: quality check uses vision only.";
  return null;
};
