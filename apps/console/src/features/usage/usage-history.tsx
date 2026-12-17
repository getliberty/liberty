import { Download, RotateCw } from "lucide-react";
import { useState } from "react";
import { HistoryContent, type HistoryView } from "@/features/metrics/retained";
import { average, reading, series, windows } from "@/features/metrics/series";
import type { Client } from "@/generated/client";
import type { InstanceHistoryResult, ProjectHistoryWindow } from "@/generated/types.gen";
import { vProjectHistoryWindow, vProjectUsageMetric } from "@/generated/valibot.gen";
import { Button, IconButton } from "@/ui/button";
import { ChoiceGroup } from "@/ui/choice-group";
import { exportUsage } from "./export";
import { type UsageInput, type UsageMetric, useUsage } from "./queries";

const ranges = vProjectHistoryWindow.options.map(({ literal }) => ({
  id: literal,
  label: windows[literal],
}));
const descriptions = {
  requests: "API requests per second",
  errors: "HTTP responses with a 5xx status per second",
  latency: "95th percentile of request duration in each interval",
  responseBytes: "API response bodies per second, excluding traffic served from CDN cache",
  querySteps: "GROQ evaluation steps per second",
} satisfies Record<UsageMetric, string>;

export function UsageHistory({ api, project }: { api: Client; project: string }) {
  const [metric, choose] = useState<UsageMetric>("requests");
  const [window, change] = useState<ProjectHistoryWindow>("day");
  const [compare, setCompare] = useState(false);
  const input = { project, metric, window };
  const current = useUsage(api, input);
  const enabled = compare && current.view.status === "ready";
  const prior = useUsage(api, { ...input, previous: true }, enabled);
  const fetching = current.fetching || (enabled && prior.fetching);
  if (current.view.status === "disabled") {
    return (
      <section className="grid gap-1 border-b pb-5">
        <h2 className="text-base font-semibold tracking-tight">API usage</h2>
        <p className="text-sm text-muted-foreground">
          Ask your instance operator to connect Prometheus for traffic history across all projects.
          Current resource counts are available below.
        </p>
      </section>
    );
  }
  return (
    <section className="grid min-w-0 grid-cols-1 gap-3">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-base font-semibold tracking-tight">Usage</h2>
        <div className="flex items-center gap-2">
          <ChoiceGroup label="Usage period" options={ranges} value={window} onChange={change} />
          <IconButton
            aria-label="Refresh usage"
            disabled={fetching}
            onClick={() => {
              current.refresh();
              if (enabled) prior.refresh();
            }}
          >
            <RotateCw aria-hidden className={fetching ? "animate-spin" : undefined} />
          </IconButton>
        </div>
      </header>
      <div className="telemetry-panel">
        <MetricPicker metric={metric} choose={choose} />
        <Report view={current.view} previous={enabled ? prior.view : undefined} input={input} />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Button
          variant="secondary"
          size="sm"
          disabled={current.view.status !== "ready"}
          aria-pressed={compare}
          className="aria-pressed:bg-brand-subtle aria-pressed:text-brand aria-pressed:border-brand/40"
          onClick={() => setCompare(!compare)}
        >
          <span aria-hidden className="w-5 border-t-2 border-dashed" />
          Compare with previous {windows[window]}
        </Button>
        <span className="text-xs text-muted-foreground">
          Times shown in your time zone · CSV in UTC
        </span>
      </div>
    </section>
  );
}

function MetricPicker({
  metric,
  choose,
}: {
  metric: UsageMetric;
  choose: (metric: UsageMetric) => void;
}) {
  return (
    <fieldset
      aria-label="Usage metric"
      className="grid grid-cols-2 gap-px bg-border @2xl:grid-cols-5"
    >
      {vProjectUsageMetric.options.map(({ literal: id }) => (
        <button
          type="button"
          className="min-h-12 last:col-span-2 @2xl:last:col-span-1 cursor-pointer bg-card px-3 py-3 text-[0.8125rem] font-medium text-muted-foreground outline-offset-[-3px] transition-colors hover:bg-accent aria-pressed:bg-brand-subtle aria-pressed:text-brand aria-pressed:shadow-[inset_0_2px_var(--color-brand)]"
          key={id}
          aria-pressed={metric === id}
          onClick={() => choose(id)}
        >
          {series[id].label}
        </button>
      ))}
    </fieldset>
  );
}

// Both endpoints are included. Independent cache fills can shift a comparison by a
// minute even when its cadence and number of points look right.
function matchesWindow(current: InstanceHistoryResult, prior: InstanceHistoryResult) {
  const first = current.points[0];
  const last = current.points.at(-1);
  if (
    !first ||
    !last ||
    current.points.length !== prior.points.length ||
    current.stepSeconds !== prior.stepSeconds
  )
    return false;
  const span = last.at - first.at;
  return current.points.every((point, i) => prior.points[i]?.at === point.at - span);
}

function Previous({
  result,
  aligned,
  metric,
}: {
  result: InstanceHistoryResult;
  aligned: boolean;
  metric: UsageMetric;
}) {
  const { points } = result;
  const count = points.filter((point) => point.value !== null).length;
  return (
    <>
      Previously {formatAverage(result, metric)} · {count} of {points.length} readings
      {!aligned && (
        <span className="block">
          Time windows shifted. Refresh both periods to align the chart.
        </span>
      )}
    </>
  );
}

function Report({
  input,
  view,
  previous,
}: {
  input: UsageInput;
  view: HistoryView;
  previous?: HistoryView;
}) {
  const { metric, window } = input;
  const current = view.status === "ready" ? view.result : undefined;
  const prior = previous?.status === "ready" ? previous.result : undefined;
  const aligned = prior && current && matchesWindow(current, prior) ? prior : undefined;
  return (
    <>
      {current && (
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 @4xl:px-5">
          <div className="grid gap-1">
            <p className="text-xs text-muted-foreground">
              {descriptions[metric]} · {metric === "latency" ? "Mean of interval p95s" : "Average"}
            </p>
            <div className="flex flex-wrap items-baseline gap-2">
              <strong className="text-2xl font-medium tracking-tight">
                {formatAverage(current, metric)}
              </strong>
              {previous && (
                <span className="text-[0.8125rem] text-muted-foreground" role="status">
                  {prior ? (
                    <Previous result={prior} aligned={!!aligned} metric={metric} />
                  ) : previous.status === "pending" ? (
                    "Loading comparison…"
                  ) : previous.status === "empty" ? (
                    "No previous readings. Check the retention period."
                  ) : (
                    "Comparison unavailable"
                  )}
                </span>
              )}
            </div>
          </div>
          <Button
            size="sm"
            variant="secondary"
            disabled={previous?.status === "pending"}
            onClick={() => exportUsage(input, current, prior)}
          >
            <Download aria-hidden />
            Export CSV
          </Button>
        </div>
      )}
      {view.status === "empty" ? (
        <p className="history-notice">
          No readings for this period. After the first API requests, allow a few minutes for
          processing.
        </p>
      ) : (
        <HistoryContent metric={metric} window={window} view={view} previous={aligned} />
      )}
    </>
  );
}

function formatAverage(result: InstanceHistoryResult, metric: UsageMetric) {
  const value = average(result.points);
  return value === null ? "—" : reading(value, series[metric].unit);
}
