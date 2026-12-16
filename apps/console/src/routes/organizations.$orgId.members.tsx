import { useSuspenseInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Users } from "lucide-react";
import { useOrgCanWrite } from "@/app/shell/section-access";
import { organizationCeiling } from "@/features/me/ceiling";
import { me } from "@/features/me/queries";
import { OrganizationMemberDetail } from "@/features/members/organization-member";
import { PeopleList } from "@/features/members/people-list";
import { organizationMembers } from "@/features/organizations/queries";
import { selectionRoute, useSelection } from "@/features/selection";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/organizations/$orgId/members")({
  ...selectionRoute,
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchInfiniteQuery(organizationMembers(context.api, params.orgId)),
      context.queryClient.fetchQuery(me(context.api)),
    ),
  component: OrganizationMembers,
});

function OrganizationMembers() {
  const { api, queryClient } = Route.useRouteContext();
  const { orgId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(organizationMembers(api, orgId));
  const standing = useSuspenseQuery(me(api));
  const selection = useSelection(Route);
  const allow = useOrgCanWrite(orgId);
  if (standing.error) throw standing.error;
  const ceiling = organizationCeiling(standing.data.result, orgId);
  return (
    <section>
      <SectionHeader
        title="Organization members"
        description="Organization roles apply across this organization. Project memberships control access to content."
      />
      <PeopleList
        query={query}
        pages={query.data.pages}
        label="Organization members"
        person={(member) => ({ ...member, id: member.userId, role: member.roleName })}
        selection={selection}
        empty={<EmptyState icon={Users} title="No organization members." />}
        renderDetail={(member) => (
          <OrganizationMemberDetail
            api={api}
            queryClient={queryClient}
            organization={orgId}
            member={member}
            ceiling={ceiling}
            canSetRole={allow("org_member.set_role")}
            canRemove={allow("org_member.remove")}
          />
        )}
      />
    </section>
  );
}
