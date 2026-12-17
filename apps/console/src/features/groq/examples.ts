import type { GroqExplainScan, GroqScanCoverage, GroqScanFallback } from "@/generated/types.gen";
import type { BadgeTone } from "@/ui/badge";

export type PerspectiveChoice = "published" | "drafts" | "raw";

export const perspectives: readonly { id: PerspectiveChoice; label: string }[] = [
  { id: "published", label: "Published" },
  { id: "drafts", label: "Drafts" },
  { id: "raw", label: "Raw" },
];

export const exampleQueries = [
  {
    label: "Latest 10",
    query: `*
  | order(_createdAt desc)
  [0...10] {
    _id,
    _type,
    title,
    _createdAt
  }`,
  },
  { label: "All types", query: "array::unique(*[]._type)" },
  { label: "Document count", query: "count(*)" },
] as const;

export const operations = ["Filter", "Order", "Slice"] as const;
type Operation = (typeof operations)[number];
export const coverageMeta: Record<
  GroqScanCoverage,
  { label: string; tone: BadgeTone; pushed: readonly Operation[] }
> = {
  exact: {
    label: "Exact SQL pushdown",
    tone: "success",
    pushed: operations,
  },
  filtered_ordered: {
    label: "Filtered + Ordered",
    tone: "success",
    pushed: ["Filter", "Order"],
  },
  filtered: {
    label: "Filtered",
    tone: "brand",
    pushed: ["Filter"],
  },
  ordered: {
    label: "Ordered",
    tone: "brand",
    pushed: ["Order"],
  },
  none: {
    label: "Rust eval",
    tone: "neutral",
    pushed: [],
  },
};

export const fallbackCopy: Record<GroqScanFallback, string> = {
  sql_error: "Pushed SQL failed in PostgreSQL and fell back to the unpushed scan.",
  self_check: "Runtime self-check detected a slice mismatch and fell back to the unpushed scan.",
};

/** Different scans may push independent operations. A single rank loses that information. */
export function receiptCoverage(scans: readonly GroqExplainScan[]) {
  const first = scans[0];
  if (!first) return "No plan";
  if (scans.some((scan) => scan.fallback)) return "Fallback";
  if (scans.some((scan) => scan.coverage !== first.coverage)) return "Mixed coverage";
  return coverageMeta[first.coverage].label;
}
