import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Globe } from "lucide-react";
import { useProjectCanWrite } from "@/app/shell/section-access";
import { AddOriginForm } from "@/features/cors/add-form";
import { OriginRow, originColumns } from "@/features/cors/origin-row";
import { origins } from "@/features/cors/queries";
import { EmptyState } from "@/ui/empty-state";
import { SectionHeader } from "@/ui/section-header";
import { Table, TableBody, TableColumns } from "@/ui/table";
import { loadResource } from "./-feedback";

export const Route = createFileRoute("/projects/$projectId/cors")({
  loader: ({ context, params }) =>
    loadResource(context.queryClient.fetchQuery(origins(context.api, params.projectId))),
  component: ProjectCors,
});

function ProjectCors() {
  const { api, queryClient } = Route.useRouteContext();
  const { projectId } = Route.useParams();
  const query = useSuspenseQuery(origins(api, projectId));
  const allow = useProjectCanWrite(projectId);
  if (query.error) throw query.error;
  const listed = query.data.result;
  return (
    <section>
      <SectionHeader
        title="CORS origins"
        description="Browsers on these origins may call this project's API. Origins the operator configures for the server apply as well and are not listed here."
        create={
          allow("cors.add")
            ? {
                label: "Allow origin",
                description: "Review the change first. Deleting an origin asks you to type its id.",
                form: <AddOriginForm api={api} queryClient={queryClient} project={projectId} />,
              }
            : undefined
        }
      />
      {listed.length === 0 ? (
        <EmptyState icon={Globe} title="No origins are allowed in this project.">
          Allow your Studio's origin so browsers there can call this project.
        </EmptyState>
      ) : (
        <Table aria-label="CORS origins">
          <TableColumns columns={originColumns} />
          <TableBody>
            {listed.map((origin) => (
              <OriginRow
                key={origin.id}
                api={api}
                queryClient={queryClient}
                origin={origin}
                canDelete={allow("cors.delete")}
              />
            ))}
          </TableBody>
        </Table>
      )}
    </section>
  );
}
