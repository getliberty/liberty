import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { KeyRound } from "lucide-react";
import { useState } from "react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { OneTimeSecret } from "@/features/one-time-secret";
import { fetchProjectRoles, useProjectRoles } from "@/features/projects/roles";
import { selectionRoute, useSelection } from "@/features/selection";
import type { Minted } from "@/features/tokens/commands";
import { CreateTokenForm } from "@/features/tokens/create-form";
import { tokens } from "@/features/tokens/queries";
import { TokenDetail, TokenItem } from "@/features/tokens/token-detail";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { SplitPane } from "@/ui/split-pane";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/tokens")({
  ...selectionRoute,
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchInfiniteQuery(tokens(context.api, params.projectId)),
      ...fetchProjectRoles(context.queryClient, context.api, params.projectId),
    ),
  component: ProjectTokens,
});

function ProjectTokens() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(tokens(api, projectId));
  const { roles, ceiling } = useProjectRoles(api, projectId);
  const selection = useSelection(Route);
  const allow = useProjectCanWrite(projectId);
  // The only copy of a token's secret: it ends with this view.
  const [minted, setMinted] = useState<Minted>();
  return (
    <section>
      <SectionHeader
        title="API tokens"
        create={
          allow("token.create")
            ? {
                label: "New API token",
                description:
                  "Review the change first. Creating it shows the token once. Store it somewhere safe.",
                form: (
                  <CreateTokenForm
                    api={api}
                    queryClient={queryClient}
                    project={projectId}
                    roles={roles}
                    ceiling={ceiling}
                    reveal={setMinted}
                  />
                ),
              }
            : undefined
        }
      />
      {minted && (
        <div className="mb-5">
          <OneTimeSecret
            label="API token"
            noun="token"
            heading={`Token for ${minted.robot.label}`}
            secret={minted.token}
            onDone={() => setMinted(undefined)}
          >
            Copy this token now. It is shown once and only its digest is stored: leaving this page
            or choosing Done removes it, and a lost token cannot be shown again.
          </OneTimeSecret>
        </div>
      )}
      <SplitPane
        query={query}
        pages={query.data.pages}
        label="API tokens"
        idOf={(robot) => robot.id}
        titleOf={(robot) => robot.label}
        selection={selection}
        empty={
          <EmptyState icon={KeyRound} title="No API tokens yet.">
            Create one for a deploy, a preview or a script that reads this project.
          </EmptyState>
        }
        renderItem={(robot) => <TokenItem robot={robot} roles={roles} />}
        renderDetail={(robot) => (
          <TokenDetail
            api={api}
            queryClient={queryClient}
            robot={robot}
            roles={roles}
            canDelete={allow("token.delete")}
          />
        )}
      />
    </section>
  );
}
