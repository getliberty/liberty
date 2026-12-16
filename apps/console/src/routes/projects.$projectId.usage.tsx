import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useSectionAccess } from "@/app/shell/section-access";
import { overview } from "@/features/overview/queries";
import { CurrentUsage } from "@/features/usage/current-usage";
import { UsageHistory } from "@/features/usage/usage-history";
import { Pending, Unavailable } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/usage")({ component: ProjectUsage });

function ProjectUsage() {
  const { access } = useSectionAccess();
  if (access.kind === "pending") return <Pending />;
  if (access.kind !== "allowed") return <Unavailable />;
  return <UsageDashboard />;
}

function UsageDashboard() {
  const { api } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  return (
    <section className="@container grid min-w-0 grid-cols-1 gap-7">
      <UsageHistory api={api} project={projectId} />
      <Snapshot />
    </section>
  );
}

function Snapshot() {
  const { api } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseQuery(overview(api, projectId));
  if (query.error) throw query.error;
  return <CurrentUsage project={projectId} overview={query.data.result} />;
}
