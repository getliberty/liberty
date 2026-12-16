import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Database } from "lucide-react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { CreateDatasetForm } from "@/features/datasets/create-form";
import { DatasetRow, datasetColumns } from "@/features/datasets/dataset-row";
import { Collection } from "@/features/projects/collection";
import { datasets } from "@/features/projects/queries";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/datasets")({
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchInfiniteQuery(datasets(context.api, params.projectId))),
  component: ProjectDatasets,
});

function ProjectDatasets() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseInfiniteQuery(datasets(api, projectId));
  const allow = useProjectCanWrite(projectId);
  return (
    <section>
      <SectionHeader
        title="Datasets"
        description="Where this project's documents live."
        create={
          allow("dataset.create")
            ? {
                label: "New dataset",
                description:
                  "Review the change first. Deleting a dataset asks you to type its name and removes its documents.",
                form: <CreateDatasetForm api={api} queryClient={queryClient} project={projectId} />,
              }
            : undefined
        }
      />
      <Collection
        query={query}
        pages={query.data.pages}
        label="Datasets"
        stacked
        columns={datasetColumns}
        empty={
          <EmptyState icon={Database} title="No datasets are visible in this project.">
            Create one to start storing documents.
          </EmptyState>
        }
        render={(dataset) => (
          <DatasetRow
            key={dataset.name}
            api={api}
            queryClient={queryClient}
            project={projectId}
            dataset={dataset}
            canFork={allow("dataset.fork")}
            canEdit={allow("dataset.edit")}
            canDelete={allow("dataset.delete")}
            canPromote={allow("dataset.mirror.promote")}
          />
        )}
      />
    </section>
  );
}
