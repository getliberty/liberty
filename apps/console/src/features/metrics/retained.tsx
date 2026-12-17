import "@/ui/styles/choices.css";
import { useQuery } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { useId } from "react";
import { instanceMetricsHistoryOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type {
  InstanceHistoryMetric,
  InstanceHistoryResult,
  InstanceHistoryWindow,
} from "@/generated/types.gen";
import { vInstanceHistoryMetric, vInstanceHistoryWindow } from "@/generated/valibot.gen";
import { IconButton } from "@/ui/button";
import { Select } from "@/ui/select";
import { Skeleton } from "@/ui/skeleton";
import { History } from "./history";
import { type Metric, series, windows } from "./series";

export type Period = "live" | InstanceHistoryWindow;

export function TimeRange({
  period,
  change,
}: {
  period: Period;
  change: (period: Period) => void;
}) {
  const name = useId();
  const options: Period[] = ["live", ...vInstanceHistoryWindow.options.map((o) => o.literal)];
  return (
    <fieldset aria-label="Telemetry range" className="choices">
      {options.map((value) => (
        <label key={value}>
          <input
            type="radio"
            className="sr-only"
            name={name}
            checked={value === period}
            onChange={() => change(value)}
          />
          {value === "live" ? "Live" : windows[value]}
        </label>
      ))}
    </fieldset>
  );
}

export function Retained({
  api,
  metric,
  window,
  choose,
}: {
  api: Client;
  metric: InstanceHistoryMetric;
  window: InstanceHistoryWindow;
  choose: (metric: InstanceHistoryMetric) => void;
}) {
  const query = useQuery({
    ...instanceMetricsHistoryOptions({ client: api, body: { metric, window } }),
    ...historyOptions,
  });
  return (
    <div className="telemetry-panel">
      <div className="history-picker">
        <Select
          aria-label="Historical metric"
          value={metric}
          onChange={(event) => {
            const option = vInstanceHistoryMetric.options.find(
              (o) => o.literal === event.currentTarget.value,
            );
            if (option) choose(option.literal);
          }}
        >
          {vInstanceHistoryMetric.options.map(({ literal }) => (
            <option key={literal} value={literal}>
              {series[literal].label}
            </option>
          ))}
        </Select>
        <IconButton
          aria-label="Refresh history"
          size="icon-sm"
          disabled={query.isFetching}
          onClick={() => query.refetch()}
        >
          <RotateCw aria-hidden className={query.isFetching ? "animate-spin" : undefined} />
        </IconButton>
      </div>
      <HistoryContent metric={metric} window={window} view={historyState(query)} />
    </div>
  );
}

type Read = { data?: { result: InstanceHistoryResult }; isError: boolean; isPaused: boolean };
export const historyOptions = {
  throwOnError: false,
  refetchInterval: ({ state }: { state: { status: string; data?: Read["data"] } }) =>
    state.status === "success" && state.data?.result.status === "pending" ? 1000 : false,
} as const;

export function historyState(query: Read) {
  const result = query.data?.result;
  if (query.isError || query.isPaused) return { status: "unavailable" } as const;
  if (!result) return { status: "pending" } as const;
  if (result.status !== "ready") return { status: result.status } as const;
  if (!result.points.some((point) => point.value !== null)) return { status: "empty" } as const;
  return { status: "ready", result } as const;
}

export type HistoryView = ReturnType<typeof historyState>;
function samples(result: InstanceHistoryResult) {
  return result.points.map(({ at, value }) => ({ at: at * 1000, value }));
}

export function HistoryContent({
  metric,
  window,
  view,
  previous,
}: {
  metric: Metric;
  window: InstanceHistoryWindow;
  view: HistoryView;
  previous?: InstanceHistoryResult;
}) {
  const { unit } = series[metric];
  return (
    <>
      {view.status === "ready" ? (
        <>
          <History
            key={metric + window}
            metric={metric}
            retained
            samples={samples(view.result)}
            previous={previous && samples(previous)}
          />
          <div className="history-caption">
            <span>
              {unit === "percent" ? "Peak across API nodes" : "Across API nodes"} ·{" "}
              {interval(view.result.stepSeconds)} intervals
            </span>
            {view.result.points.some((p) => p.value === null) && (
              <span>Gaps indicate missing readings</span>
            )}
          </div>
        </>
      ) : view.status === "unavailable" ? (
        <p className="history-notice" role="status">
          History is unavailable. Check the metrics connection and refresh.
        </p>
      ) : view.status === "pending" ? (
        <Skeleton className="h-56" />
      ) : view.status === "disabled" ? (
        <p className="history-notice">
          History is off. Connect a Prometheus-compatible backend in the Console server
          configuration. See <code>deploy/compose/metrics.md</code> for setup.
        </p>
      ) : (
        <p className="history-notice">
          No readings for this period. Check that the API server exports this metric and that its
          job matches the Console.
        </p>
      )}
    </>
  );
}

function interval(seconds: number) {
  return seconds % 3600 === 0 ? `${seconds / 3600}h` : `${seconds / 60}m`;
}
