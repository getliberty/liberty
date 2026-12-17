import { useQuery } from "@tanstack/react-query";
import { ChevronDown, Pause, Play, RotateCw } from "lucide-react";
import { useState } from "react";
import type { Client } from "@/generated/client";
import type {
  InstanceHistoryMetric,
  InstanceRuntimeMetricsSnapshot as Snapshot,
} from "@/generated/types.gen";
import { Button, IconButton } from "@/ui/button";
import { cn } from "@/ui/cn";
import { exactInstant } from "@/ui/dates";
import { FormStatus } from "@/ui/form-status";
import { Skeleton } from "@/ui/skeleton";
import { BackupStatus } from "./backup";
import { Capacity } from "./capacity";
import { formatBytes, formatUptime, hitRatePercent, processRss } from "./format";
import { runtimeMetrics } from "./queries";
import { type Period, Retained, TimeRange } from "./retained";

const pollSeconds = 5;

function Reading({
  label,
  value,
  alert,
  pending,
}: {
  label: string;
  value: string | number;
  alert?: boolean;
  pending?: boolean;
}) {
  return (
    <div className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-1">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className={cn("font-medium", alert && "text-destructive", pending && "text-warning")}>
        {value}
      </dd>
    </div>
  );
}

function Queues({ queues }: Pick<Snapshot, "queues">) {
  return (
    <div className="grid gap-2 border-t px-4 py-3 @4xl:px-5">
      <dl className="grid gap-x-6 gap-y-2 text-xs @xs:grid-cols-2 @3xl:grid-cols-4 @4xl:gap-x-10">
        <Reading
          label="Pending transactions"
          value={queues.pendingTxns}
          pending={queues.pendingTxns > 0}
        />
        <Reading
          label="Unflushed batches"
          value={queues.unflushedSequencerBatches}
          pending={queues.unflushedSequencerBatches > 0}
        />
        <Reading
          label="Queued webhooks"
          value={queues.webhookPending}
          pending={queues.webhookPending > 0}
        />
        <Reading
          label="Failed webhooks"
          value={queues.webhookFailed}
          alert={queues.webhookFailed > 0}
        />
      </dl>
      {queues.capped && (
        <p className="text-xs text-warning">Queue scan limit reached. Some counts may be higher.</p>
      )}
    </div>
  );
}

function ServerReadings({
  realtime,
  queryCache: cache,
}: Pick<Snapshot, "realtime" | "queryCache">) {
  const rate = cache && hitRatePercent(cache.hits, cache.misses);
  return (
    <>
      {realtime && (
        <dl className="grid content-start gap-2">
          <Reading
            label="SSE listeners"
            value={`${realtime.activeListeners} / ${realtime.maxListeners}`}
          />
          <Reading
            label="Presence sockets"
            value={`${realtime.activePresenceSockets} in ${realtime.activePresenceRooms} rooms`}
          />
          <Reading label="Requests" value={`${realtime.requestsInUse} / ${realtime.requestsMax}`} />
          <Reading
            label="Query slots"
            value={`${realtime.querySlotsInUse} / ${realtime.querySlotsMax}`}
          />
        </dl>
      )}
      {cache && (
        <dl className="grid content-start gap-2">
          <Reading
            label="Query cache"
            value={rate === null ? "No lookups" : `${rate.toFixed(0)}% hit rate`}
          />
          <Reading
            label="Cache weight"
            value={`${formatBytes(cache.weightBytes)} / ${formatBytes(cache.maxWeightBytes)}`}
          />
          <Reading label="Entries / evictions" value={`${cache.entries} / ${cache.evictions}`} />
          <Reading label="Hits / misses" value={`${cache.hits} / ${cache.misses}`} />
        </dl>
      )}
    </>
  );
}

function Details({ snap }: { snap: Snapshot }) {
  const { host, process, realtime, queryCache: cache } = snap;
  const load = [host.loadAvg1m, host.loadAvg5m, host.loadAvg15m].map((v) => v.toFixed(2));

  return (
    <details className="group border-t bg-muted/30 text-xs">
      <summary className="flex cursor-pointer items-center justify-between gap-2 px-4 py-3 text-muted-foreground hover:text-foreground @4xl:px-5">
        <span className="flex items-center gap-1.5 font-medium">
          <ChevronDown
            aria-hidden
            className="size-3.5 transition-transform group-open:rotate-180"
          />
          Runtime details
        </span>
        <span>Uptime {formatUptime(process.uptimeSeconds)}</span>
      </summary>
      <div
        className={cn(
          "grid gap-5 px-4 pb-4 @xl:grid-cols-2 @4xl:px-5",
          realtime && cache && "@4xl:grid-cols-3",
        )}
      >
        <dl className="grid content-start gap-2">
          <Reading label="Process CPU" value={`${process.cpuPercent.toFixed(1)}%`} />
          <Reading {...processRss(process)} />
          <Reading label="Virtual memory" value={formatBytes(process.virtualBytes)} />
          <Reading label="Load (1 / 5 / 15 min)" value={load.join(" / ")} />
        </dl>
        <ServerReadings realtime={realtime} queryCache={cache} />
        {!realtime && !cache && (
          <p className="max-w-prose leading-relaxed text-muted-foreground">
            This Console runs in a standalone process. For listeners, presence and query cache
            metrics, see the OpenTelemetry dashboard for your <code>liberty serve</code> node.
          </p>
        )}
      </div>
    </details>
  );
}

type ControlsProps = {
  live: boolean;
  fetching: boolean;
  toggle: () => void;
  refresh: () => void;
};

function Controls({ live, fetching, toggle, refresh }: ControlsProps) {
  return (
    <div className="flex items-center gap-1">
      <Button variant="ghost" size="sm" onClick={toggle} className="@max-xs:size-7 @max-xs:p-0">
        {live ? <Pause aria-hidden /> : <Play aria-hidden />}
        <span className="@max-xs:sr-only">{live ? "Pause" : "Resume"}</span>
      </Button>
      <IconButton
        aria-label="Refresh runtime telemetry"
        title="Refresh runtime telemetry"
        size="icon-sm"
        disabled={fetching}
        onClick={refresh}
      >
        <RotateCw aria-hidden className={cn(fetching && "animate-spin")} />
      </IconButton>
    </div>
  );
}

function Header({
  live,
  offline,
  loaded,
  fetching,
  toggle,
  refresh,
  period,
  change,
}: ControlsProps & {
  period: Period;
  change: (period: Period) => void;
  offline: boolean;
  loaded: boolean;
}) {
  const state = offline
    ? loaded
      ? "Stale"
      : "Unavailable"
    : loaded
      ? `Live · ${pollSeconds}s`
      : "Connecting";
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="flex items-center gap-3">
        <h2 className="text-base font-semibold tracking-tight">
          {period === "live" ? "Console host & database" : "API history"}
        </h2>
        {period === "live" && (
          <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <span
              aria-hidden
              className={cn(
                "size-1.5 rounded-full",
                offline ? "bg-warning" : live && loaded ? "bg-success" : "bg-muted-foreground",
              )}
            />
            {live ? state : "Paused"}
          </span>
        )}
      </div>
      <div className="flex grow flex-wrap items-center justify-between gap-2 @xs:grow-0">
        {period === "live" && (
          <Controls live={live} fetching={fetching} toggle={toggle} refresh={refresh} />
        )}
        <TimeRange period={period} change={change} />
      </div>
    </div>
  );
}

/** Only mount for instance admins so other sessions never request instance.metrics. */
export function RuntimeMetricsPanel({ api }: { api: Client }) {
  const [period, change] = useState<Period>("live");
  const [metric, choose] = useState<InstanceHistoryMetric>("hostCpu");
  const [live, setLive] = useState(true);
  const query = useQuery({
    ...runtimeMetrics(api),
    enabled: live && period === "live",
    staleTime: 0,
    refetchInterval: live ? pollSeconds * 1000 : false,
    throwOnError: false,
  });
  const snap = query.data?.result;
  const offline = query.isError || query.isPaused;
  return (
    <section aria-label="Server and runtime telemetry" className="@container grid min-w-0 gap-3">
      <Header
        period={period}
        change={change}
        live={live}
        offline={offline}
        loaded={!!snap}
        fetching={query.isFetching}
        toggle={() => setLive((v) => !v)}
        refresh={() => query.refetch()}
      />
      {period !== "live" && <Retained api={api} metric={metric} window={period} choose={choose} />}
      <div hidden={period !== "live"}>
        {offline && (
          <FormStatus
            failure={`Unable to refresh telemetry. Check the connection and retry.${snap ? ` Last updated ${exactInstant(new Date(query.dataUpdatedAt).toISOString())}.` : ""}`}
          />
        )}
        {snap ? (
          <div className="telemetry-panel">
            <Capacity choose={choose} snap={snap} updated={query.dataUpdatedAt} />
            <Queues queues={snap.queues} />
            <Details snap={snap} />
            {snap.backup && <BackupStatus report={snap.backup} />}
          </div>
        ) : (
          !offline && <Skeleton className="h-96 @3xl:h-56" />
        )}
      </div>
    </section>
  );
}
