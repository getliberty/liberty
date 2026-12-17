import { series } from "@/features/metrics/series";
import type { InstanceHistoryResult } from "@/generated/types.gen";
import type { UsageInput, UsageMetric } from "./queries";

/** Only known metric names and numeric readings enter the CSV. Preserve gaps as blank cells. */
export function usageCsv(
  metric: UsageMetric,
  current: InstanceHistoryResult,
  previous?: InstanceHistoryResult,
) {
  const unit = { seconds: "seconds", bytesRate: "bytes_per_second", rate: "per_second" }[
    series[metric].unit
  ];
  const lines = ["period,time_utc,metric,unit,value"];
  function append(period: string, result: InstanceHistoryResult) {
    for (const { at, value } of result.points) {
      lines.push([period, new Date(at * 1000).toISOString(), metric, unit, value ?? ""].join(","));
    }
  }
  append("current", current);
  if (previous) append("previous", previous);
  return `${lines.join("\r\n")}\r\n`;
}

export function exportUsage(
  input: UsageInput,
  current: InstanceHistoryResult,
  previous?: InstanceHistoryResult,
) {
  const csv = new Blob([usageCsv(input.metric, current, previous)], {
    type: "text/csv;charset=utf-8",
  });
  const link = document.createElement("a");
  link.href = URL.createObjectURL(csv);
  link.download = `${input.project}-${input.metric}-${input.window}.csv`;
  try {
    link.click();
  } finally {
    setTimeout(() => URL.revokeObjectURL(link.href), 0);
  }
}
