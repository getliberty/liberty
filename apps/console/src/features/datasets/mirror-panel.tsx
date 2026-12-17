import {
  AlertTriangle,
  CheckCircle2,
  Clock,
  Lock,
  PauseCircle,
  Radio,
  RefreshCw,
} from "lucide-react";
import type { ReactNode } from "react";
import type { DatasetMirrorInfo, DatasetMirrorStateKind } from "@/generated/types.gen";
import { Alert } from "@/ui/alert";
import { Badge, type BadgeTone } from "@/ui/badge";
import { compactDuration, exactInstant } from "@/ui/dates";

const stateMeta: Record<
  DatasetMirrorStateKind,
  { tone: BadgeTone; health: string; icon: typeof Radio }
> = {
  bootstrapping: {
    tone: "brand",
    health: "Initial baseline export in progress",
    icon: RefreshCw,
  },
  streaming: {
    tone: "success",
    health: "Streaming changes from the source",
    icon: Radio,
  },
  paused: {
    tone: "warning",
    health: "Replication paused",
    icon: PauseCircle,
  },
  failed: {
    tone: "destructive",
    health: "Replication stopped. Check the mirror error before resuming.",
    icon: AlertTriangle,
  },
};

const numberFormat = new Intl.NumberFormat();
/** Sync age says nothing about lag on a quiet source, or when the state changed. */
function syncAge(lastSync: string | null, now: number) {
  return lastSync
    ? `Last sync · ${compactDuration(now - Date.parse(lastSync))} ago`
    : "No sync yet";
}

/** Status badge for an active one-way mirror replica. */
export function MirrorBadge({ state }: { state: DatasetMirrorStateKind }) {
  const { tone, icon: Icon } = stateMeta[state];
  return (
    <Badge tone={tone}>
      <Icon aria-hidden />
      Mirror · {state}
    </Badge>
  );
}

function SyncCounts({ mirror }: { mirror: DatasetMirrorInfo }) {
  const counts = [
    ["Documents", mirror.documentsSynced],
    ["Transactions", mirror.transactionsSynced],
    ["Assets", mirror.assetsSynced],
  ] as const;
  return (
    <dl className="grid grid-cols-2 gap-3 tabular-nums sm:grid-cols-4">
      {counts.map(([label, count]) => (
        <div key={label}>
          <dt>{label}</dt>
          <dd className="mt-1 text-sm font-medium text-foreground">{numberFormat.format(count)}</dd>
        </div>
      ))}
      <div>
        <dt>Cursor</dt>
        <dd className="mt-1 flex items-center gap-1 text-sm font-medium text-foreground">
          {mirror.hasCursor ? (
            <>
              <CheckCircle2 aria-hidden className="size-3.5 text-success" />
              Checkpointed
            </>
          ) : (
            <>
              <Clock aria-hidden className="size-3.5 text-warning" />
              Pending
            </>
          )}
        </dd>
      </div>
    </dl>
  );
}

export function MirrorPanel(props: {
  mirror: DatasetMirrorInfo;
  now: number;
  promote?: ReactNode;
  forkReasonId?: string;
}) {
  const { mirror, now } = props;

  return (
    <div className="grid w-full min-w-0 gap-3 rounded-md border border-border bg-muted/30 p-3 text-xs wrap-anywhere text-muted-foreground">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="grid gap-1">
          <span className="inline-flex items-center gap-1.5">
            <Lock aria-hidden className="size-3" />
            Read-only replica of
          </span>
          <code className="text-foreground">
            {mirror.sourceUrl} / {mirror.sourceDataset}
          </code>
        </p>
        <span className="tabular-nums">{syncAge(mirror.lastSyncedAt, now)}</span>
      </div>
      <SyncCounts mirror={mirror} />
      {props.forkReasonId && (
        <p id={props.forkReasonId}>
          {mirror.state === "failed"
            ? "Recover the mirror before forking."
            : "Forking is available once the initial sync finishes."}
        </p>
      )}
      {mirror.lastError && (
        <Alert role="alert" tone="destructive">
          Mirror error: {mirror.lastError}
        </Alert>
      )}
      <details className="border-t border-border pt-2">
        <summary className="cursor-pointer font-medium text-foreground">
          Replication details{props.promote && " & promotion"}
        </summary>
        <p className="my-2">{stateMeta[mirror.state].health}</p>
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          <dt>API version</dt>
          <dd className="font-mono">{mirror.apiVersion}</dd>
          <dt>Last sync</dt>
          <dd>{mirror.lastSyncedAt ? exactInstant(mirror.lastSyncedAt) : "Never"}</dd>
          {mirror.lastTransactionId && (
            <>
              <dt>Last transaction</dt>
              <dd className="font-mono select-all">{mirror.lastTransactionId}</dd>
            </>
          )}
        </dl>
        <p className="mt-3">Writes, webhooks and scheduled releases stay locked while mirroring.</p>
        {props.promote && (
          <>
            <p className="my-2 leading-relaxed">
              Before promoting, pause source writes, verify the last transaction matches the source
              and stop <code className="text-foreground">liberty shadow mirror</code>.
            </p>
            {props.promote}
          </>
        )}
      </details>
    </div>
  );
}
