import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Database } from "lucide-react";
import { GroqPlayground } from "@/features/groq/playground";
import { datasets } from "@/features/projects/queries";
import { EmptyState } from "@/ui/empty-state";
import { LoadMore } from "@/ui/load-more";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/groq")({
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchInfiniteQuery(datasets(context.api, params.projectId))),
  component: ProjectGroq,
});

function ProjectGroq() {
  const { api } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(datasets(api, projectId));
  const names = query.data.pages.flatMap((page) => page.result.map((item) => item.name));

  return (
    <section className="grid gap-5">
      {query.error && <p role="alert">{query.error.message}</p>}
      <LoadMore query={query} />
      {names.length === 0 ? (
        <EmptyState icon={Database} title="No datasets are visible in this project.">
          Create a dataset before running GROQ queries.
        </EmptyState>
      ) : (
        <GroqPlayground key={projectId} api={api} project={projectId} datasets={names} />
      )}
    </section>
  );
}
