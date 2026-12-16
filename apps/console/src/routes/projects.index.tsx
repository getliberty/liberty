import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { FolderSearch } from "lucide-react";
import { useProjectCreation } from "@/features/projects/crud";
import { projects } from "@/features/projects/queries";
import { EmptyState } from "@/ui/empty-state";
import { Directory } from "./-directory";

export const Route = createFileRoute("/projects/")({
  loader: async ({ context }) => {
    await context.queryClient.fetchInfiniteQuery(projects(context.api));
  },
  component: ProjectDirectory,
});

function ProjectDirectory() {
  const { api } = Route.useRouteContext();
  const query = useSuspenseInfiniteQuery(projects(api));
  return (
    <Directory
      title="Projects"
      query={query}
      pages={query.data.pages}
      create={useProjectCreation()}
      empty={
        <EmptyState icon={FolderSearch} title="No projects are visible.">
          Console access alone does not grant project membership. Ask an organization administrator
          to add you to a project.
        </EmptyState>
      }
    />
  );
}
