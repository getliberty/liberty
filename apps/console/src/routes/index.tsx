import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { ArrowUpRight, RotateCw } from "lucide-react";
import { useState } from "react";
import { OrganizationLink } from "@/app/shell/organization-names";
import { useStanding } from "@/app/shell/section-access";
import { projectSection } from "@/app/shell/sections";
import { readAccess } from "@/features/me/access";
import { ProjectActivity } from "@/features/overview/project-activity";
import { overview } from "@/features/overview/queries";
import { useProjectCreation } from "@/features/projects/crud";
import { projects } from "@/features/projects/queries";
import type { ProjectSummary } from "@/generated/types.gen";
import { Button, IconButton } from "@/ui/button";
import { LoadMore } from "@/ui/load-more";
import { useCreation } from "@/ui/section-header";
import { Select } from "@/ui/select";
import { Skeleton } from "@/ui/skeleton";
import { PageHeading } from "./-feedback";

export const Route = createFileRoute("/")({
  loader: ({ context }) => context.queryClient.prefetchInfiniteQuery(projects(context.api)),
  component: Home,
});

function Home() {
  const creation = useCreation(useProjectCreation());
  return (
    <div className="@container grid min-w-0 gap-6 sm:gap-7">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <PageHeading>Home</PageHeading>
        {creation.trigger}
      </header>
      {creation.panel}
      <ProjectFocus />
    </div>
  );
}

function ProjectFocus() {
  const { api } = Route.useRouteContext();
  const query = useInfiniteQuery({ ...projects(api), throwOnError: false });
  const [selected, select] = useState("");
  const rows = query.data?.pages.flatMap((page) => page.result) ?? [];
  const current = rows.find((p) => p.id === selected) ?? rows[0];
  if (query.isPending) return <Skeleton className="h-24" />;
  return (
    <section className="grid min-w-0 gap-4">
      <div className="flex flex-wrap items-center gap-3">
        <h2 className="mr-auto text-base font-semibold tracking-tight">Project activity</h2>
        {current && rows.length > 1 && (
          <Select
            className="max-w-52"
            aria-label="Active project"
            value={current.id}
            onChange={(event) => select(event.currentTarget.value)}
          >
            {rows.map((p) => (
              <option key={p.id} value={p.id}>
                {p.displayName || p.id}
                {p.displayName && p.displayName !== p.id ? ` · ${p.id}` : ""}
              </option>
            ))}
          </Select>
        )}
        <LoadMore query={query} />
        <Link
          to="/projects"
          className="inline-flex items-center gap-1 text-[0.8125rem] font-medium text-muted-foreground hover:text-brand"
        >
          All projects <ArrowUpRight aria-hidden className="size-3.5" />
        </Link>
      </div>
      {query.isError && (
        <p role="status">
          Could not load projects.{" "}
          <Button variant="secondary" size="sm" onClick={() => query.refetch()}>
            Retry
          </Button>
        </p>
      )}
      {current ? (
        <FocusDetails project={current} />
      ) : (
        !query.isError && (
          <p className="text-muted-foreground">
            No projects are visible. Ask an organization administrator for access.
          </p>
        )
      )}
    </section>
  );
}

function FocusDetails({ project }: { project: ProjectSummary }) {
  const { api } = Route.useRouteContext();
  const standing = useStanding();
  const { id: projectId, organizationId } = project;
  const target = { project: projectId, organization: organizationId };
  const playground = projectSection("/projects/$projectId/groq");
  const canQuery = readAccess(standing.data?.result, target, playground.read).kind === "allowed";
  const access = readAccess(
    standing.data?.result,
    target,
    projectSection("/projects/$projectId/").read,
  );
  const allowed = access.kind === "allowed" || (standing.isError && access.kind === "unknown");
  const query = useQuery({ ...overview(api, projectId), enabled: allowed, throwOnError: false });
  return (
    <div className="min-w-0 rounded-xl border border-border bg-card shadow-raised">
      <div className="flex flex-wrap items-center gap-2 rounded-t-xl bg-muted/50 px-4 py-2.5 text-[0.8125rem] text-muted-foreground @4xl:px-5">
        <OrganizationLink id={organizationId} className="wrap-anywhere hover:text-brand" />
        <span aria-hidden>/</span>
        <Link
          to="/projects/$projectId"
          params={{ projectId }}
          className="mr-auto inline-flex items-center gap-1 font-semibold wrap-anywhere text-foreground hover:text-brand"
        >
          {project.displayName || projectId}
          <ArrowUpRight aria-hidden className="size-3.5 shrink-0" />
        </Link>
        {canQuery && (
          <Link
            to={playground.to}
            params={{ projectId }}
            className="inline-flex min-h-7 items-center gap-1.5 rounded-md px-2 font-medium text-foreground transition-colors hover:bg-brand-subtle hover:text-brand"
          >
            <playground.icon aria-hidden className="size-3.5" /> {playground.label} playground
          </Link>
        )}
        {allowed && (
          <IconButton
            aria-label="Refresh project activity"
            size="icon-sm"
            disabled={query.isFetching}
            onClick={() => query.refetch()}
          >
            <RotateCw aria-hidden />
          </IconButton>
        )}
      </div>
      {allowed &&
        (query.isError ? (
          <p role="status" className="p-4 text-muted-foreground">
            Project activity could not load. Refresh to retry.
          </p>
        ) : query.data ? (
          <ProjectActivity projectId={projectId} data={query.data.result} />
        ) : (
          <Skeleton className="m-4 h-20" />
        ))}
    </div>
  );
}
