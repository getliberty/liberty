import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { People, Tokens } from "@/features/overview/counts";
import { DatasetActivity } from "@/features/overview/dataset-activity";
import { MetricsNote } from "@/features/overview/metrics-note";
import { overview } from "@/features/overview/queries";
import { WebhookHealth } from "@/features/overview/webhook-health";
import { DeleteProjectCard, EditProjectCard } from "@/features/projects/crud";
import { project } from "@/features/projects/queries";
import { UsageSummary } from "@/features/usage/summary";
import { Settings } from "@/ui/settings";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/")({
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchQuery(overview(context.api, params.projectId))),
  component: ProjectOverview,
});

/** What a part says when your role does not list it. */
const withheld = "Your role in this project does not include this.";

function ProjectOverview() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const { data } = useSuspenseQuery(overview(api, projectId));
  const details = useSuspenseQuery(project(api, projectId));
  const allow = useProjectCanWrite(projectId);
  const { datasets, members, tokens, webhooks } = data.result;
  const summary = details.data.result;
  const edit = allow("project.update");
  const remove = allow("project.delete");
  const now = Date.now();
  return (
    <div className="@container grid min-w-0 gap-6">
      <UsageSummary api={api} project={summary} />
      <DatasetActivity projectId={projectId} datasets={datasets} withheld={withheld} now={now} />
      <div className="grid gap-6 border-y border-border py-5 @2xl:grid-cols-[3fr_2.5fr_3.5fr] @2xl:gap-0 @2xl:divide-x @2xl:divide-border @2xl:*:px-4 @2xl:*:first:pl-0 @2xl:*:last:pr-0">
        <People projectId={projectId} members={members} withheld={withheld} />
        <Tokens projectId={projectId} tokens={tokens} withheld={withheld} />
        <WebhookHealth projectId={projectId} webhooks={webhooks} withheld={withheld} now={now} />
      </div>
      <MetricsNote />
      {(edit || remove) && (
        <Settings title="Project settings">
          {edit && (
            <EditProjectCard
              key={summary.displayName}
              api={api}
              queryClient={queryClient}
              project={summary}
            />
          )}
          {remove && <DeleteProjectCard api={api} queryClient={queryClient} project={summary} />}
        </Settings>
      )}
    </div>
  );
}
