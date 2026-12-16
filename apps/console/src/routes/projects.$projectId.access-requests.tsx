import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Inbox } from "lucide-react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { accessRequests } from "@/features/access-requests/queries";
import { RequestRow, requestColumns } from "@/features/access-requests/request-row";
import { Collection } from "@/features/projects/collection";
import { fetchProjectRoles, useProjectRoles } from "@/features/projects/roles";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/access-requests")({
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchInfiniteQuery(accessRequests(context.api, params.projectId)),
      ...fetchProjectRoles(context.queryClient, context.api, params.projectId),
    ),
  component: ProjectAccessRequests,
});

function ProjectAccessRequests() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(accessRequests(api, projectId));
  const { roles, ceiling } = useProjectRoles(api, projectId);
  const allow = useProjectCanWrite(projectId);
  const now = Date.now();
  return (
    <section>
      <SectionHeader
        title="Access requests"
        description="People ask from Studio to join this project or to change their role. Notes and addresses are written by the requester."
      />
      <Collection
        query={query}
        pages={query.data.pages}
        label="Access requests"
        columns={requestColumns}
        empty={
          <EmptyState icon={Inbox} title="No access requests.">
            Requests people send from Studio appear here for you to approve or decline.
          </EmptyState>
        }
        render={(request) => (
          <RequestRow
            key={request.id}
            api={api}
            queryClient={queryClient}
            request={request}
            roles={roles}
            ceiling={ceiling}
            now={now}
            canApprove={allow("access_request.approve")}
            canDecline={allow("access_request.decline")}
          />
        )}
      />
    </section>
  );
}
