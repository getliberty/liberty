import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { UserPlus, Users } from "lucide-react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { PeopleList } from "@/features/members/people-list";
import { ProjectMemberDetail } from "@/features/members/project-member";
import { members } from "@/features/projects/queries";
import { fetchProjectRoles, roleTitle, useProjectRoles } from "@/features/projects/roles";
import { selectionRoute, useSelection } from "@/features/selection";
import { buttonClass } from "@/ui/button";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/members")({
  ...selectionRoute,
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchInfiniteQuery(members(context.api, params.projectId)),
      ...fetchProjectRoles(context.queryClient, context.api, params.projectId),
    ),
  component: ProjectMembers,
});

function ProjectMembers() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(members(api, projectId));
  const { roles, ceiling } = useProjectRoles(api, projectId);
  const selection = useSelection(Route);
  const allow = useProjectCanWrite(projectId);
  const invite = allow("invite.create") && ceiling.size > 0;
  return (
    <section>
      <SectionHeader
        title="Direct members"
        description="People assigned directly to this project. Organization roles and API tokens are managed separately."
        actions={
          invite && (
            <Link
              to="/projects/$projectId/invitations"
              params={{ projectId }}
              className={buttonClass({ variant: "secondary" })}
            >
              <UserPlus aria-hidden /> Invitations
            </Link>
          )
        }
      />
      <PeopleList
        query={query}
        pages={query.data.pages}
        label="Direct members"
        person={(member) => ({
          ...member,
          id: member.userId,
          role: roleTitle(roles, member.roleName),
        })}
        selection={selection}
        empty={<EmptyState icon={Users} title="No direct members." />}
        renderDetail={(member) => (
          <ProjectMemberDetail
            api={api}
            queryClient={queryClient}
            project={projectId}
            member={member}
            roles={roles}
            ceiling={ceiling}
            canSetRole={allow("member.set_role")}
            canRemove={allow("member.remove")}
          />
        )}
      />
    </section>
  );
}
