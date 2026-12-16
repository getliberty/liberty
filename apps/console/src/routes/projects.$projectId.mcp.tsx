import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { hasInstanceAccess, useCanWrite, useStanding } from "@/app/shell/section-access";
import { ContentMcpPolicyCard } from "@/features/projects/content-policy";
import { McpActivityCard } from "@/features/projects/mcp-activity";
import { McpConnectCard } from "@/features/projects/mcp-connect";
import { project } from "@/features/projects/queries";

export const Route = createFileRoute("/projects/$projectId/mcp")({
  component: McpSettings,
});

function McpSettings() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const { data } = useSuspenseQuery(project(api, projectId));
  const standing = useStanding();
  const isInstanceAdmin = hasInstanceAccess(standing);
  const canEdit = useCanWrite("project.content_policy.set", {
    project: projectId,
    organization: data.result.organizationId,
  });
  return (
    <div className="grid gap-6">
      <ContentMcpPolicyCard
        api={api}
        queryClient={queryClient}
        project={projectId}
        policy={data.result.contentMcpPolicy}
        canEdit={canEdit}
      />
      <McpConnectCard project={projectId} policy={data.result.contentMcpPolicy} />
      <McpActivityCard api={api} isInstanceAdmin={isInstanceAdmin} />
    </div>
  );
}
