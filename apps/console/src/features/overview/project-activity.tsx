import { Link } from "@tanstack/react-router";
import { ChevronRight, Database } from "lucide-react";
import type { ReactNode } from "react";
import type { ProjectSection } from "@/app/shell/sections";
import { datasetAnchor } from "@/features/datasets/anchor";
import { cn } from "@/ui/cn";
import { RelativeTime } from "@/ui/relative-time";
import { count, counted } from "./counts";
import type { Overview } from "./queries";
import { windowText } from "./webhook-health";

function Action(props: {
  projectId: string;
  to: ProjectSection["to"];
  label: string;
  value: ReactNode;
  attention?: boolean;
}) {
  return (
    <Link
      to={props.to}
      params={{ projectId: props.projectId }}
      className="group -mx-2 flex min-h-9 items-center gap-2 rounded-md px-2 py-1.5 transition-colors hover:bg-muted hover:text-brand"
    >
      <span className="mr-auto">{props.label}</span>
      <span className={cn("font-medium", props.attention && "text-warning")}>{props.value}</span>
      <ChevronRight
        className="size-3.5 text-muted-foreground transition-transform group-hover:translate-x-0.5"
        aria-hidden
      />
    </Link>
  );
}

export function ProjectActivity({ projectId, data }: { projectId: string; data: Overview }) {
  const { datasets, members, webhooks } = data;
  if (!datasets && !members && !webhooks) return null;
  return (
    <div
      className={cn(
        "grid min-w-0 divide-y border-t text-[0.8125rem] tabular-nums",
        datasets &&
          (members || webhooks) &&
          "@2xl:grid-cols-[1.45fr_1fr] @2xl:divide-x @2xl:divide-y-0",
      )}
    >
      {datasets && <RecentDatasets datasets={datasets} projectId={projectId} />}
      {(members || webhooks) && (
        <div className="grid min-w-0 content-start px-4 py-3 @4xl:px-5">
          <h3 className="mb-1.5 text-xs font-medium text-muted-foreground">Access & delivery</h3>
          {members && (
            <Action
              projectId={projectId}
              to="/projects/$projectId/access-requests"
              label="Pending access requests"
              value={count(members.pendingAccessRequests)}
              attention={members.pendingAccessRequests > 0}
            />
          )}
          {members && (
            <Action
              projectId={projectId}
              to="/projects/$projectId/invitations"
              label="Open invitations"
              value={count(members.pendingInvitations)}
            />
          )}
          {webhooks && (
            <Action
              projectId={projectId}
              to="/projects/$projectId/webhooks"
              label={`Failed delivery attempts · ${windowText(webhooks.windowSeconds)}`}
              value={count(webhooks.failed)}
              attention={webhooks.failed.value > 0}
            />
          )}
        </div>
      )}
    </div>
  );
}

function RecentDatasets({
  datasets,
  projectId,
}: {
  datasets: NonNullable<Overview["datasets"]>;
  projectId: string;
}) {
  const now = Date.now();
  return (
    <div className="min-w-0 px-4 py-3 @4xl:px-5">
      <h3 className="mb-1.5 text-xs font-medium text-muted-foreground">Recent datasets</h3>
      {datasets.length ? (
        datasets.map((row) => (
          <div
            key={row.name}
            className="flex min-h-9 flex-wrap items-center gap-x-4 gap-y-1 border-b border-border/60 py-1.5 last:border-0"
          >
            <Link
              to="/projects/$projectId/datasets"
              params={{ projectId }}
              hash={datasetAnchor(row.name)}
              className="mr-auto inline-flex min-w-0 items-center gap-2 font-medium wrap-anywhere hover:text-brand"
            >
              <Database aria-hidden className="size-4 shrink-0 text-muted-foreground" />
              {row.name}
            </Link>
            <span>
              {count(row.documents)} {counted(row.documents.value, "document", "documents")}
            </span>
            {row.unsequenced.value > 0 ? (
              <Link
                to="/projects/$projectId"
                params={{ projectId }}
                className="rounded-md bg-warning-subtle px-1.5 py-0.5 text-xs text-warning hover:underline"
              >
                {count(row.unsequenced)} {counted(row.unsequenced.value, "commit", "commits")}{" "}
                awaiting sequencing
              </Link>
            ) : (
              <span className="text-muted-foreground">
                {row.lastCommitAt ? (
                  <>
                    Committed <RelativeTime at={row.lastCommitAt} now={now} />
                  </>
                ) : (
                  "No commits"
                )}
              </span>
            )}
          </div>
        ))
      ) : (
        <Action
          projectId={projectId}
          to="/projects/$projectId/datasets"
          label="Datasets"
          value="No datasets yet"
        />
      )}
    </div>
  );
}
