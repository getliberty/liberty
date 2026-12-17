import type { InstanceRuntimeMetricsSnapshot as Snapshot } from "@/generated/types.gen";
/** Semantic health tone for a utilization percentage (`0..100`). */
export type MetricTone = "healthy" | "elevated" | "saturated";

const units = ["B", "KiB", "MiB", "GiB", "TiB"] as const;

/** Formats a byte count cleanly with binary IEC units (`128.0 MiB`). */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return unit === 0 ? `${Math.round(value)} B` : `${value.toFixed(1)} ${units[unit]}`;
}

/** Formats elapsed uptime seconds into compact human-readable spans (`2d 4h 12m`). */
export function formatUptime(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (days > 0) return `${days}d ${hours}h ${minutes}m`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m ${secs}s`;
  return `${secs}s`;
}

/** Clamps a ratio `used / total` into a `0..100` percentage. */
export function percentOf(used: number, total: number): number {
  if (!Number.isFinite(used) || !Number.isFinite(total) || total <= 0) return 0;
  return Math.max(0, Math.min(100, (used / total) * 100));
}

/** Classifies a utilization percentage (`>= 90` saturated, `>= 75` elevated). */
export function utilizationTone(percent: number): MetricTone {
  if (percent >= 90) return "saturated";
  if (percent >= 75) return "elevated";
  return "healthy";
}

/** Computes cache hit ratio percentage, or `null` when no lookups have occurred. */
export function hitRatePercent(hits: number, misses: number): number | null {
  const total = hits + misses;
  return total > 0 ? percentOf(hits, total) : null;
}

export function processRss(process: Snapshot["process"]) {
  return { label: "Liberty Console RSS", value: formatBytes(process.rssBytes) };
}
