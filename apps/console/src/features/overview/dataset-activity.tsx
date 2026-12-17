import { Link } from "@tanstack/react-router";
import { CircleCheck } from "lucide-react";
import { datasetAnchor } from "@/features/datasets/anchor";
import { MirrorBadge } from "@/features/datasets/mirror-panel";
import { Badge } from "@/ui/badge";
import { RelativeTime } from "@/ui/relative-time";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/ui/table";
import { count } from "./counts";
import { OverviewCard } from "./overview-card";
import type { DatasetActivity as Activity, Bounded, Overview } from "./queries";

/** A cap gives only a lower bound. Compare only when the displayed counts share an exact scale. */
function documentScale(datasets: Activity[]) {
  if (datasets.length < 2 || datasets.some(({ documents }) => documents.capped)) return null;
  const largest = datasets.reduce((max, { documents }) => Math.max(max, documents.value), 0);
  return largest > 0 ? largest : null;
}

const columns = ["Dataset", "Documents", "Last commit", "Sequence", "Awaiting sequencing"] as const;

function ActivityTable(props: { projectId: string; datasets: Activity[]; now: number }) {
  const scale = documentScale(props.datasets);
  return (
    <Table
      stacked
      aria-label="Most recently committed datasets"
      className="whitespace-nowrap tabular-nums"
    >
      <TableHeader>
        {columns.map((column) => (
          <TableHead key={column} className="not-first:text-right">
            {column}
          </TableHead>
        ))}
      </TableHeader>
      <TableBody>
        {props.datasets.map((dataset) => (
          <ActivityRow
            key={dataset.name}
            projectId={props.projectId}
            dataset={dataset}
            scale={scale}
            now={props.now}
          />
        ))}
      </TableBody>
    </Table>
  );
}

/**
 * Sequencing makes commits available to listeners and webhooks. Delivery is tracked separately.
 */
function Sequencing(props: { datasets: Activity[] }) {
  const waiting = props.datasets.filter((dataset) => dataset.unsequenced.value > 0);
  if (!waiting.length) {
    if (props.datasets.every((dataset) => dataset.headSeq == null)) {
      return <p className="text-xs text-muted-foreground">No commits yet.</p>;
    }
    return (
      <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <CircleCheck aria-hidden className="size-3.5 shrink-0 text-success" />
        All commits in these datasets are sequenced.
      </p>
    );
  }
  const names = waiting.map((dataset) => dataset.name).join(", ");
  return (
    <p role="status" className="text-[0.8125rem] wrap-anywhere text-warning">
      Commits are waiting to be sequenced in {names}. Listeners and webhooks receive them after
      sequencing.
    </p>
  );
}

function DocumentCount({ documents, scale }: { documents: Bounded; scale: number | null }) {
  return (
    <div className="flex items-center justify-end gap-3">
      {scale !== null && (
        <span
          aria-hidden
          className="h-1 w-16 shrink-0 overflow-hidden rounded-full bg-muted @max-2xl:hidden"
        >
          <span
            className="block h-full bg-brand"
            style={{ width: `${(documents.value / scale) * 100}%` }}
          />
        </span>
      )}
      <span className="min-w-[6ch] text-right">{count(documents)}</span>
    </div>
  );
}

function ActivityRow(props: {
  projectId: string;
  dataset: Activity;
  scale: number | null;
  now: number;
}) {
  const { dataset, scale } = props;
  return (
    <TableRow>
      <TableCell className="font-mono text-[0.8125rem]">
        <Link
          to="/projects/$projectId/datasets"
          params={{ projectId: props.projectId }}
          hash={datasetAnchor(dataset.name)}
          className="rounded-sm font-medium underline-offset-3 hover:text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          {dataset.name}
        </Link>
        {dataset.mirror && (
          <span className="ml-2 inline-flex align-middle">
            <MirrorBadge state={dataset.mirror.state} />
          </span>
        )}
      </TableCell>
      <TableCell mobileLabel={columns[1]}>
        <DocumentCount documents={dataset.documents} scale={scale} />
      </TableCell>
      <TableCell mobileLabel={columns[2]} className="text-right text-muted-foreground">
        {dataset.lastCommitAt ? (
          <RelativeTime at={dataset.lastCommitAt} now={props.now} />
        ) : (
          "Never"
        )}
      </TableCell>
      <TableCell mobileLabel={columns[3]} className="text-right text-muted-foreground">
        {dataset.headSeq == null ? "—" : count(dataset.headSeq)}
      </TableCell>
      <TableCell mobileLabel={columns[4]} className="text-right">
        {dataset.unsequenced.value > 0 ? (
          <Badge tone="warning">
            {count(dataset.unsequenced)}
            {dataset.oldestUnsequencedAt && (
              <>
                {" since "}
                <RelativeTime at={dataset.oldestUnsequencedAt} now={props.now} />
              </>
            )}
          </Badge>
        ) : (
          <span className="text-muted-foreground">None</span>
        )}
      </TableCell>
    </TableRow>
  );
}

/** The project's most recently committed datasets and whether their commits are sequenced. */
export function DatasetActivity(props: {
  projectId: string;
  datasets: Overview["datasets"];
  withheld: string;
  now: number;
}) {
  const datasets = props.datasets;
  return (
    <OverviewCard
      section="/projects/$projectId/datasets"
      projectId={props.projectId}
      shown={datasets != null}
      withheld={props.withheld}
    >
      {datasets &&
        (datasets.length ? (
          <>
            <ActivityTable projectId={props.projectId} datasets={datasets} now={props.now} />
            <Sequencing datasets={datasets} />
          </>
        ) : (
          <p className="text-sm text-muted-foreground">
            No datasets yet. Create one to start storing documents.
          </p>
        ))}
    </OverviewCard>
  );
}
