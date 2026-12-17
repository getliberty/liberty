import { memo, useId, useMemo, useState } from "react";
import { average, type Metric, reading, series } from "./series";
import "./telemetry.css";

export type Sample = { at: number; value: number | null };

const time = new Intl.DateTimeFormat("en-GB", { timeStyle: "medium" });
const stamp = new Intl.DateTimeFormat("en-GB", {
  month: "short",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});

// Live points are evenly spaced observations. The server pads historical
// series with explicit gaps at each missing interval, including both ends.
type HistoryProps = {
  metric: Metric;
  previous?: Sample[];
  samples: Sample[];
  retained?: boolean;
};

function describe({ metric, samples, retained, previous }: HistoryProps) {
  const { label, unit } = series[metric];
  const values = samples.flatMap((s) => (s.value === null ? [] : [s.value]));
  if (!values.length) return null;
  const peak = Math.max(...values);
  const bound = Math.max(peak, ...(previous ?? []).map((sample) => sample.value ?? 0));
  const ceiling = unit === "percent" ? Math.max(100, bound) : bound || 1;
  const format = (value: number) => reading(value, unit);
  const clock = retained ? stamp : time;
  const summary = retained
    ? `${values.length} of ${samples.length} readings`
    : `${samples.length} samples · Average ${format(average(samples) ?? 0)}`;
  return {
    label,
    ceiling,
    format,
    clock,
    peak: format(peak),
    summary,
    samples,
    retained,
    previous,
  };
}
type Chart = NonNullable<ReturnType<typeof describe>>;

export function History(props: HistoryProps) {
  const { metric, samples, retained, previous } = props;
  const chart = useMemo(
    () => describe({ metric, samples, retained, previous }),
    [metric, samples, retained, previous],
  );
  const [cursor, inspect] = useState<number>();
  const last = samples.length - 1;
  const index = samples.findIndex((s) => s.at === cursor);
  const active = index < 0 ? samples.findLastIndex((s) => s.value !== null) : index;
  const point = samples[active];
  const first = samples[0];
  const end = samples[last];
  if (!chart || !point || !first || !end) return null;
  const { label, clock, format, summary, peak } = chart;
  const value = point.value === null ? "No reading" : format(point.value);
  const moment = clock.format(point.at);
  const prior = previous?.[active];
  const comparison = prior
    ? `Previous · ${prior.value === null ? "No reading" : format(prior.value)} · ${clock.format(prior.at)}`
    : undefined;

  const selection = { active, inspect, inspecting: index >= 0, point, moment, value, comparison };
  return (
    <div className="history reveal" data-retained={retained}>
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
        <div className="flex flex-wrap items-baseline gap-x-2">
          <strong className="font-medium text-foreground">{label}</strong>
          <span className="font-semibold text-brand">{value}</span>
          <span>{moment}</span>
          {comparison && (
            <span className="inline-flex items-center gap-1">
              <span aria-hidden className="w-5 border-t-2 border-dashed" />
              {comparison}
            </span>
          )}
        </div>
        {last > 0 && (
          <span>
            {summary} · Peak {peak}
          </span>
        )}
      </div>
      <Plot chart={chart} selection={selection} />
      <div className="history-period">
        <span>{last > 0 && clock.format(first.at)}</span>
        <span>{clock.format(end.at)}</span>
      </div>
      {metric === "hostMemory" && (
        <p>
          RAM used across the host. On macOS this includes wired and compressed memory. Usage alone
          doesn’t measure memory pressure.
        </p>
      )}
    </div>
  );
}

type Selection = {
  active: number;
  inspect: (at: number | undefined) => void;
  inspecting: boolean;
  comparison?: string;
  point: Sample;
  moment: string;
  value: string;
};

function Plot({ chart, selection }: { chart: Chart; selection: Selection }) {
  const { samples, label, ceiling, format, peak, retained } = chart;
  const { active, inspect, inspecting, point, moment, value } = selection;
  const last = samples.length - 1;
  return (
    <div className="history-plot">
      <div className="history-scale" aria-hidden>
        {[ceiling, ceiling / 2, 0].map((value) => (
          <span key={value}>{format(value)}</span>
        ))}
      </div>
      {last > 0 && chart.previous && (
        <Line
          samples={chart.previous}
          ceiling={ceiling}
          title={`${label} · previous period`}
          previous
        />
      )}
      {last > 0 && (
        <Line
          samples={samples}
          ceiling={ceiling}
          title={`${label} · last ${samples.length} samples · peak ${peak}`}
        />
      )}
      <span style={{ left: `${last ? (active * 100) / last : 100}%` }}>
        {point.value !== null && <i style={{ bottom: `${(point.value * 100) / ceiling}%` }} />}
        {inspecting && (
          <span
            className="history-tip"
            data-flip={active > last / 2}
            data-high={point.value !== null && point.value > ceiling / 2}
            aria-hidden
          >
            {moment}
            <strong>{value}</strong>
          </span>
        )}
      </span>
      {last > 0 ? (
        <input
          type="range"
          min={0}
          max={last}
          value={active}
          aria-label={`Inspect ${label} samples`}
          aria-valuetext={[`${moment} · ${value}`, selection.comparison]
            .filter(Boolean)
            .join(" · ")}
          onChange={(event) => inspect(samples[event.currentTarget.valueAsNumber]?.at)}
          onPointerMove={(event) => {
            const { left, width } = event.currentTarget.getBoundingClientRect();
            inspect(samples[Math.round(((event.clientX - left) / width) * last)]?.at);
          }}
          onPointerLeave={() => inspect(undefined)}
          onBlur={() => inspect(undefined)}
        />
      ) : (
        <p className="absolute inset-0 grid place-items-center px-4 text-center text-muted-foreground">
          <span className="bg-card px-2 py-1">
            {retained ? "One reading in this period" : "Trend starts with the next reading"}
          </span>
        </p>
      )}
    </div>
  );
}

type Segment = { start: number; end: number; points: string[] };

// Split at every missing point. A zero-length round stroke keeps a lone
// measurement visible without joining it to another interval.
const Line = memo(function Line({
  samples,
  ceiling,
  title,
  previous = false,
}: {
  previous?: boolean;
  samples: Sample[];
  ceiling: number;
  title: string;
}) {
  const gradient = useId();
  const segments: Segment[] = [];
  let segment: Segment | undefined;
  for (const [index, sample] of samples.entries()) {
    if (sample.value === null) {
      segment = undefined;
      continue;
    }
    const x = (index * 100) / (samples.length - 1);
    if (!segment) {
      segment = { start: x, end: x, points: [] };
      segments.push(segment);
    }
    segment.end = x;
    segment.points.push(`${x},${100 - (sample.value * 100) / ceiling}`);
  }
  return (
    <svg
      className={previous ? "text-muted-foreground" : undefined}
      role="img"
      aria-label={title}
      viewBox="0 0 100 100"
      preserveAspectRatio="none"
    >
      <defs>
        <linearGradient id={gradient} x2="0" y2="1">
          <stop stopColor="currentColor" stopOpacity=".16" />
          <stop offset="1" stopColor="currentColor" stopOpacity=".01" />
        </linearGradient>
      </defs>
      {segments.map(({ points, start, end }) => {
        const path = points.join(" ");
        return (
          <g key={start}>
            {!previous && (
              <polygon points={`${start},100 ${path} ${end},100`} fill={`url(#${gradient})`} />
            )}
            <polyline
              points={start === end ? `${path} ${path}` : path}
              fill="none"
              stroke="currentColor"
              vectorEffect="non-scaling-stroke"
              strokeWidth={previous ? 1.25 : 1.75}
              strokeDasharray={previous ? "4 4" : undefined}
              strokeLinejoin="round"
              strokeLinecap="round"
            />
          </g>
        );
      })}
    </svg>
  );
});
