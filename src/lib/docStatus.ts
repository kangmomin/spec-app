export type DocStatus = "draft" | "review" | "approved" | "undecided";

export const DOC_STATUSES: readonly DocStatus[] = ["draft", "review", "approved", "undecided"];

export const STATUS_LABELS: Record<DocStatus, string> = {
  draft: "초안",
  review: "검토 중",
  approved: "확정",
  undecided: "미확정",
};
