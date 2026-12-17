import type { InstanceHistoryMetric, InstanceHistoryWindow } from "@/generated/types.gen";
import { formatBytes } from "./format";

export const windows = { hour: "1h", day: "24h", week: "7d", month: "30d" } satisfies Record<
  InstanceHistoryWindow,
  string
>;

const runtimeSeries = {
  hostCpu: { label: "Host CPU", unit: "percent" },
  hostMemory: { label: "Host memory", unit: "percent" },
  primaryPool: { label: "Primary pool", unit: "percent" },
  commitPool: { label: "Write commit pool", unit: "percent" },
  requests: { label: "HTTP requests", unit: "rate" },
  errors: { label: "HTTP 5xx", unit: "rate" },
  latency: { label: "Request latency · p95", unit: "seconds" },
  poolWait: { label: "Database wait · p95", unit: "seconds" },
  webhookFailures: { label: "Failed webhooks", unit: "rate" },
} as const satisfies Record<
  InstanceHistoryMetric,
  { label: string; unit: "percent" | "rate" | "seconds" }
>;

export const series = {
  ...runtimeSeries,
  responseBytes: { label: "Bandwidth", unit: "bytesRate" },
  querySteps: { label: "GROQ steps", unit: "rate" },
} as const;
export type Metric = keyof typeof series;
export type Unit = (typeof series)[Metric]["unit"];

const precision = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 3 });
export function reading(value: number, unit: Unit) {
  if (unit === "bytesRate")
    return value < 1024 ? `${precision.format(value)} B/s` : `${formatBytes(value)}/s`;
  if (unit === "percent") return `${value.toFixed(1)}%`;
  if (unit === "seconds") return `${precision.format(value * 1000)} ms`;
  return `${precision.format(value)}/s`;
}

/** Average only observed intervals. For a latency series these are interval p95s,
 * never a percentile of the entire window. */
export function average(points: readonly { value: number | null }[]) {
  let sum = 0;
  let n = 0;
  for (const { value } of points) {
    if (value !== null) {
      sum += value;
      n++;
    }
  }
  return n ? sum / n : null;
}
