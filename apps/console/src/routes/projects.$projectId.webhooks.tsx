import { useSuspenseInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Webhook } from "lucide-react";
import { useState } from "react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { OneTimeSecret } from "@/features/one-time-secret";
import { datasets } from "@/features/projects/queries";
import { selectionRoute, useSelection } from "@/features/selection";
import type { Signed } from "@/features/webhooks/commands";
import { CreateHookForm } from "@/features/webhooks/create-form";
import { HookDetail } from "@/features/webhooks/hook-detail";
import { HookItem } from "@/features/webhooks/hook-item";
import { hooks } from "@/features/webhooks/queries";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { SplitPane } from "@/ui/split-pane";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/webhooks")({
  ...selectionRoute,
  loader: ({ context, params }) =>
    loadResource(
      context.queryClient.fetchQuery(hooks(context.api, params.projectId)),
      context.queryClient.fetchInfiniteQuery(datasets(context.api, params.projectId)),
    ),
  component: ProjectWebhooks,
});

function ProjectWebhooks() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseQuery(hooks(api, projectId));
  const named = useSuspenseInfiniteQuery(datasets(api, projectId));
  const selection = useSelection(Route);
  const allow = useProjectCanWrite(projectId);
  if (query.error) throw query.error;
  if (named.error) throw named.error;
  // The only copy of a new webhook's secret: it ends with this view.
  const [signed, setSigned] = useState<Signed>();
  // The datasets loaded so far; a webhook can still name any other, or every dataset.
  const names = named.data.pages.flatMap(({ result }) => result.map(({ name }) => name));
  return (
    <section>
      <SectionHeader
        title="Webhooks"
        description="Each webhook sends a request when documents change. Its URL must reach a public address."
        create={
          allow("hook.create")
            ? {
                label: "New webhook",
                description: "Review the change first. Deleting a webhook asks you to type its id.",
                form: (
                  <CreateHookForm
                    api={api}
                    queryClient={queryClient}
                    project={projectId}
                    datasets={names}
                    reveal={setSigned}
                  />
                ),
              }
            : undefined
        }
      />
      {signed && (
        <div className="mb-5">
          <OneTimeSecret
            label="Signing secret"
            noun="secret"
            heading={`Secret for ${signed.hook.name}`}
            secret={signed.secret}
            onDone={() => setSigned(undefined)}
          >
            Copy this secret now to verify deliveries. It is stored sealed and never shown again:
            leaving this page or choosing Done removes it. To change it, edit the webhook.
          </OneTimeSecret>
        </div>
      )}
      <SplitPane
        pages={[query.data]}
        label="Webhooks"
        idOf={(hook) => hook.id}
        titleOf={(hook) => hook.name}
        selection={selection}
        empty={
          <EmptyState icon={Webhook} title="No webhooks in this project.">
            Create one to rebuild a site or notify a service when content changes.
          </EmptyState>
        }
        renderItem={(hook) => <HookItem api={api} hook={hook} />}
        renderDetail={(hook) => (
          <HookDetail
            api={api}
            queryClient={queryClient}
            hook={hook}
            datasets={names}
            canUpdate={allow("hook.update")}
            canDelete={allow("hook.delete")}
          />
        )}
      />
    </section>
  );
}
