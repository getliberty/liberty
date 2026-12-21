import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, notFound, Outlet } from "@tanstack/react-router";
import { Building } from "lucide-react";
import { is } from "valibot";
import { OrganizationLink } from "@/app/shell/organization-names";
import { project } from "@/features/projects/queries";
import { vProjectGet } from "@/generated/valibot.gen";
import { Ident } from "@/ui/ident";
import { loadResource, missingResource, PageHeading, Unavailable } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId")({
  params: {
    parse({ projectId }) {
      if (!is(vProjectGet.entries.project, projectId)) throw notFound();
      return { projectId };
    },
  },
  notFoundComponent: Unavailable,
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchQuery(project(context.api, params.projectId))),
  component: ProjectLayout,
});

function ProjectLayout() {
  const { api } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const details = useSuspenseQuery(project(api, projectId));
  if (missingResource(details.error)) throw details.error;
  const { displayName, organizationId } = details.data.result;
  return (
    <div className="grid min-w-0 gap-6">
      <header className="grid gap-1.5 border-b border-border pb-5">
        <PageHeading key={projectId}>{displayName || projectId}</PageHeading>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 text-[0.8125rem] text-muted-foreground">
          <Ident value={projectId} label="project id" />
          <span className="inline-flex items-center gap-1.5">
            <Building aria-hidden className="size-3.5" />
            Organization{" "}
            <OrganizationLink
              id={organizationId}
              className="font-medium text-foreground hover:text-primary hover:underline"
            />
          </span>
        </div>
      </header>
      <Outlet key={projectId} />
    </div>
  );
}
