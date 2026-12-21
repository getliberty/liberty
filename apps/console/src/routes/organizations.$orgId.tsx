import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, notFound, Outlet } from "@tanstack/react-router";
import { is } from "valibot";
import { organization } from "@/features/organizations/queries";
import { vOrgGet } from "@/generated/valibot.gen";
import { Ident } from "@/ui/ident";
import { loadResource, missingResource, PageHeading, Unavailable } from "./-feedback";

export const Route = createFileRoute("/organizations/$orgId")({
  params: {
    parse({ orgId }) {
      if (!is(vOrgGet.entries.organization, orgId)) throw notFound();
      return { orgId };
    },
  },
  notFoundComponent: Unavailable,
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchQuery(organization(context.api, params.orgId))),
  component: OrganizationLayout,
});

function OrganizationLayout() {
  const { api } = Route.useRouteContext();
  const { orgId } = Route.useParams();
  const details = useSuspenseQuery(organization(api, orgId));
  if (missingResource(details.error)) throw details.error;
  return (
    <div className="grid min-w-0 gap-6">
      <header className="grid gap-1.5 border-b border-border pb-5">
        <PageHeading key={orgId}>{details.data.result.name || orgId}</PageHeading>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 text-[0.8125rem] text-muted-foreground">
          <span className="inline-flex min-w-0 items-center gap-2">
            Organization ID <Ident value={orgId} label="organization id" />
          </span>
          {details.data.result.slug && (
            <span>
              Slug <code className="ident">{details.data.result.slug}</code>
            </span>
          )}
        </div>
      </header>
      <Outlet key={orgId} />
    </div>
  );
}
