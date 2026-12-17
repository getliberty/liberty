import { ChevronDown } from "lucide-react";
import { useId, useState } from "react";
import type {
  InstanceHistoryMetric,
  InstancePoolUsage,
  InstanceRuntimeMetricsSnapshot as Snapshot,
} from "@/generated/types.gen";
import { cn } from "@/ui/cn";
import { formatBytes, type MetricTone, percentOf, processRss, utilizationTone } from "./format";
import { History, type Sample } from "./history";
import { series } from "./series";

const tones: Record<MetricTone | "neutral", string> = {
  neutral: "text-brand",
  healthy: "text-brand",
  elevated: "text-warning",
  saturated: "text-destructive",
};

function poolReading(metric: InstanceHistoryMetric, pool: InstancePoolUsage) {
  const waiting = pool.pending > 0;
  const status = waiting ? `${pool.pending} waiting` : `${pool.idle} idle`;
  return {
    metric,
    detail: `${pool.used}/${pool.max} used · ${status}`,
    percent: percentOf(pool.used, pool.max),
    tone: waiting ? ("saturated" as const) : undefined,
    color: waiting ? tones.saturated : undefined,
  };
}

const pressureSignals = {
  normal: { detail: "Normal pressure", color: "text-success", tone: "healthy" },
  warning: { detail: "Pressure warning", color: tones.elevated, tone: "elevated" },
  critical: { detail: "Critical pressure", color: tones.saturated, tone: "saturated" },
} satisfies Record<
  NonNullable<Snapshot["host"]["pressure"]>,
  { detail: string; color: string; tone: MetricTone }
>;

// The host's own pressure rating takes precedence. PSI measures time stalled,
// not severity. Never infer pressure from RAM occupancy or invent PSI thresholds.
function memorySignal({ pressure, stallPercent }: Snapshot["host"]) {
  if (pressure != null) return pressureSignals[pressure];
  return {
    detail:
      stallPercent == null ? "Pressure unavailable" : `Stalled ${stallPercent.toFixed(2)}% · 10s`,
    color: undefined,
    tone: "neutral" as const,
  };
}

function usedBytes(used?: number | null, total?: number | null) {
  if (used == null) return "Unavailable";
  return total == null || total === 0
    ? formatBytes(used)
    : `${formatBytes(used)} / ${formatBytes(total)}`;
}

function MemoryBreakdown({ host, process }: Pick<Snapshot, "host" | "process">) {
  const figures = [
    { label: "RAM used", value: usedBytes(host.memoryUsedBytes, host.memoryTotalBytes) },
    {
      label: "Swap used",
      value:
        host.swapTotalBytes === 0 && host.swapUsedBytes === 0
          ? "No swap"
          : usedBytes(host.swapUsedBytes, host.swapTotalBytes),
    },
    { label: "Compressed data", value: usedBytes(host.compressedBytes) },
    processRss(process),
  ];
  return (
    <section aria-label="Memory breakdown" className="memory-breakdown">
      <dl>
        {figures.map(({ label, value }) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      <p>
        RSS is the local Console process’s resident memory.
        {host.stallPercent != null &&
          " Linux PSI reports the share of time at least one task stalled on memory over the last 10 seconds."}
      </p>
    </section>
  );
}

function readings({ host, pools }: Snapshot) {
  return [
    {
      metric: "hostCpu" as const,
      detail: `${host.cpuCount} logical CPUs`,
      percent: host.cpuUsagePercent,
      color: undefined,
      tone: undefined,
    },
    {
      metric: "hostMemory" as const,
      ...memorySignal(host),
      percent: percentOf(host.memoryUsedBytes, host.memoryTotalBytes),
    },
    poolReading("primaryPool", pools.primary),
    poolReading("commitPool", pools.commit),
  ];
}

type Reading = ReturnType<typeof readings>[number];

function Gauge({
  reading,
  open,
  toggle,
  panel,
}: {
  reading: Reading;
  open: boolean;
  toggle: () => void;
  panel: string;
}) {
  const { metric, percent, detail, color, tone } = reading;
  return (
    <button
      type="button"
      className={cn("capacity-gauge", tones[tone ?? utilizationTone(percent)])}
      aria-expanded={open}
      aria-controls={panel}
      onClick={toggle}
    >
      <span className="flex items-center justify-between gap-1 text-xs font-medium text-muted-foreground @3xl:text-[0.8125rem]">
        {series[metric].label}{" "}
        <ChevronDown aria-hidden className="size-3.5 shrink-0 transition-transform" />
      </span>
      <span className="text-2xl font-medium tracking-[-0.04em] text-foreground @4xl:text-[1.75rem] @4xl:leading-8">
        {percent.toFixed(1)}
        <span className="ml-1 text-sm tracking-normal text-muted-foreground">%</span>
      </span>
      <span aria-hidden className="capacity-track">
        <span style={{ transform: `scaleX(${percent / 100})` }} />
      </span>
      <span className={cn("text-xs", color ?? "text-muted-foreground", color && "font-medium")}>
        {detail}
      </span>
    </button>
  );
}

// Keep a bounded, mount-local window. Changes of selected gauge reuse the same observations.
const sampleLimit = 36;
export function Capacity({
  snap,
  updated,
  choose,
}: {
  snap: Snapshot;
  updated: number;
  choose: (metric: InstanceHistoryMetric) => void;
}) {
  const panel = useId();
  const current = readings(snap);
  const [selected, select] = useState<InstanceHistoryMetric | undefined>(() => current[0]?.metric);
  const [history, setHistory] = useState<{ at: number; readings: Reading[] }[]>([]);
  if (history.at(-1)?.at !== updated) {
    setHistory([...history.slice(1 - sampleLimit), { at: updated, readings: current }]);
  }
  const samples: Sample[] = history.flatMap((row) => {
    const point = row.readings.find((r) => r.metric === selected);
    return point ? [{ at: row.at, value: point.percent }] : [];
  });
  return (
    <>
      <div className="grid gap-px bg-border @[16rem]:grid-cols-2 @3xl:grid-cols-4">
        {current.map((reading) => (
          <Gauge
            key={reading.metric}
            reading={reading}
            open={selected === reading.metric}
            panel={panel}
            toggle={() => {
              select(selected === reading.metric ? undefined : reading.metric);
              choose(reading.metric);
            }}
          />
        ))}
      </div>
      <div id={panel} hidden={!selected}>
        {selected === "hostMemory" && <MemoryBreakdown host={snap.host} process={snap.process} />}
        {selected && <History key={selected} metric={selected} samples={samples} />}
      </div>
    </>
  );
}
