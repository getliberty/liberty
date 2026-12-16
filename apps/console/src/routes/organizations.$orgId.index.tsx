import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { FolderClosed, Users } from "lucide-react";
import { GatedEntry } from "@/app/shell/nav-link";
import { useOrgCanWrite, useStanding } from "@/app/shell/section-access";
import { sectionOf } from "@/app/shell/sections";
import { readAccess } from "@/features/me/access";
import { DeleteOrganizationCard, EditOrganizationCard } from "@/features/organizations/crud";
import { organization } from "@/features/organizations/queries";
import { useProjectCreation } from "@/features/projects/crud";
import { ProjectList } from "@/features/projects/project-list";
import { projects } from "@/features/projects/queries";
import { Alert } from "@/ui/alert";
import { Badge } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { EmptyState } from "@/ui/empty-state";
import { LoadMore } from "@/ui/load-more";
import { SectionHeader } from "@/ui/section-header";
import { Settings } from "@/ui/settings";
import { SkeletonOutline } from "@/ui/skeleton";

export const Route = createFileRoute("/organizations/$orgId/")({
  component: OrganizationOverview,
});

function OrganizationOverview() {
  const { orgId } = Route.useParams();
  const create = useProjectCreation(orgId);
  return (
    <div className="@container grid min-w-0 gap-7">
      <div className="grid min-w-0 gap-7 @[45rem]:grid-cols-[minmax(0,1fr)_18rem]">
        <section className="min-w-0">
          <SectionHeader title="Projects" create={create} />
          <OrganizationProjects />
        </section>
        <OrganizationAccess />
      </div>
      <OrganizationSettings />
    </div>
  );
}

/** project.list spans organizations. Keep its cursor reachable even on a page with no matches. */
function OrganizationProjects() {
  const { api } = Route.useRouteContext();
  const { orgId } = Route.useParams();
  const query = useInfiniteQuery({ ...projects(api), throwOnError: false });
  if (query.isPending) return <SkeletonOutline label="Loading projects" shapes={["h-16"]} />;
  if (query.isError) {
    return (
      <Alert role="alert" tone="warning" title="Couldn’t load projects">
        <Button
          size="sm"
          variant="secondary"
          disabled={query.isFetching}
          onClick={() => query.refetch()}
        >
          Try again
        </Button>
      </Alert>
    );
  }
  const rows = query.data.pages.flatMap(({ result }) =>
    result.filter((project) => project.organizationId === orgId),
  );
  return (
    <div className="grid min-w-0 gap-3">
      {rows.length ? (
        <ProjectList projects={rows} />
      ) : (
        <EmptyState
          icon={FolderClosed}
          title={
            query.hasNextPage
              ? "No matches in the projects loaded so far."
              : "No visible projects in this organization."
          }
        />
      )}
      <LoadMore query={query} />
    </div>
  );
}

const members = sectionOf("/organizations/$orgId/members");

function OrganizationAccess() {
  const { orgId } = Route.useParams();
  const standing = useStanding();
  const principal = standing.data?.result;
  const roles = principal?.organizations.find((org) => org.organization === orgId)?.roles;
  return (
    <section className="min-w-0">
      <SectionHeader title="Your access" />
      <div className="grid gap-3 rounded-lg border border-border bg-card p-4 shadow-raised">
        {principal ? (
          <div className="flex flex-wrap items-center gap-2">
            <code className="ident mr-auto">{principal.id}</code>
            {roles?.length ? (
              roles.map((role) => <Badge key={role}>{role}</Badge>)
            ) : (
              <span className="text-xs text-muted-foreground">No organization role</span>
            )}
          </div>
        ) : standing.isError ? (
          <p role="status">Couldn’t load your role.</p>
        ) : (
          <SkeletonOutline label="Loading your role" shapes={["h-5"]} />
        )}
        {members && principal && (
          <GatedEntry
            access={readAccess(principal, { organization: orgId }, members.read)}
            label={members.label}
          >
            <Link
              to="/organizations/$orgId/members"
              params={{ orgId }}
              className={buttonClass({ variant: "secondary" })}
            >
              <Users aria-hidden />
              {members.label}
            </Link>
          </GatedEntry>
        )}
      </div>
    </section>
  );
}

function OrganizationSettings() {
  const { api, queryClient } = Route.useRouteContext();
  const { orgId } = Route.useParams();
  const { data } = useSuspenseQuery(organization(api, orgId));
  const org = data.result;
  const allow = useOrgCanWrite(orgId);
  const edit = allow("org.update");
  const remove = allow("org.delete");
  if (!edit && !remove) return null;
  return (
    <Settings title="Organization settings">
      {edit && (
        <EditOrganizationCard
          key={JSON.stringify([org.name, org.slug])}
          api={api}
          queryClient={queryClient}
          organization={org}
        />
      )}
      {remove && <DeleteOrganizationCard api={api} queryClient={queryClient} organization={org} />}
    </Settings>
  );
}
