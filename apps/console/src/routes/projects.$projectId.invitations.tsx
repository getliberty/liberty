import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Mail } from "lucide-react";
import { useState } from "react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { InvitationCode } from "@/features/invitations/code";
import { InvitationRow, invitationColumns } from "@/features/invitations/invitation-row";
import { InviteForm } from "@/features/invitations/invite-form";
import type { Issued } from "@/features/invitations/issue";
import { invitations } from "@/features/invitations/queries";
import { Collection } from "@/features/projects/collection";
import { fetchProjectRoles, roleTitle, useProjectRoles } from "@/features/projects/roles";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/invitations")({
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchInfiniteQuery(invitations(context.api, params.projectId)),
      ...fetchProjectRoles(context.queryClient, context.api, params.projectId),
    ),
  component: ProjectInvitations,
});

function ProjectInvitations() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(invitations(api, projectId));
  const { roles, ceiling } = useProjectRoles(api, projectId);
  const allow = useProjectCanWrite(projectId);
  // The only copy of an accept code: it ends with this view.
  const [issued, setIssued] = useState<Issued>();
  return (
    <section>
      <SectionHeader
        title="Invitations"
        create={
          allow("invite.create")
            ? {
                label: "Invite member",
                description:
                  "Review the role and email address before creating a one-time invitation code.",
                form: (
                  <InviteForm
                    api={api}
                    queryClient={queryClient}
                    project={projectId}
                    roles={roles}
                    ceiling={ceiling}
                    reveal={setIssued}
                  />
                ),
              }
            : undefined
        }
      />
      {issued && (
        <div className="mb-5">
          <InvitationCode
            heading={`Invite code for ${issued.invitationId}`}
            issued={issued}
            onDone={() => setIssued(undefined)}
          />
        </div>
      )}
      <Collection
        query={query}
        pages={query.data.pages}
        label="Invitations"
        columns={invitationColumns}
        empty={
          <EmptyState icon={Mail} title="No invitations yet.">
            Invitations appear here until the recipient accepts.
          </EmptyState>
        }
        render={(invitation) => (
          <InvitationRow
            key={invitation.id}
            api={api}
            queryClient={queryClient}
            invitation={invitation}
            roleTitle={roleTitle(roles, invitation.roleName)}
            reveal={setIssued}
            canReissue={allow("invite.reissue")}
            canRevoke={allow("invite.revoke")}
          />
        )}
      />
    </section>
  );
}
